package dev.komo.android

import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.net.http.SslError
import android.os.Message
import android.util.Base64
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.HttpAuthHandler
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.Toast
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicReference

/** 占满屏幕的 Komo 网页。只有去 Komo 的流量走内置代理，网页里别的地址照常直连。 */
class WebPage(
    private val activity: Activity,
    private val page: Connection.Phase.Browsing,
    /** 存着的首页，没有就去取。 */
    html: String?,
    private val onFailure: (String) -> Unit,
    /** 网页进程没了，这一页不能再用。 */
    private val onGone: () -> Unit,
    /** 网页的 `theme-color` 变了；状态栏图标的深浅跟着它。 */
    private val onThemeColor: (Int) -> Unit,
    private val pickFiles: (Intent, ValueCallback<Array<Uri>>) -> Unit,
    /** 在浏览器里打开登录页。 */
    private val openTab: (String) -> Unit,
    /** 登录 cookie 可能变了，没登录时是空的。 */
    private val onCookie: (String) -> Unit,
) : FrameLayout(activity) {
    private val home = Uri.parse(page.url)
    /** 最下面是 Komo 本身，上面盖着它自己打开的新窗口。 */
    private val pages = mutableListOf<WebView>()
    private var closed = false
    /** 正在浏览器里进行的那次登录：[signedIn] 要用的口令，和登录完去哪。 */
    private var signingIn: Pair<String, String?>? = null
    /** 只在刚打开时用一次：网页自己刷新是要新的。 */
    private val saved = AtomicReference(html)

    init {
        val main = open()
        if (WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE) && WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE_REVERSE_BYPASS)) {
            val route = ProxyConfig.Builder()
                .addProxyRule("http://${page.proxy.host}:${page.proxy.port}")
                .addBypassRule(home.host.orEmpty())
                .setReverseBypassEnabled(true)
                .build()
            ProxyController.getInstance().setProxyOverride(route, activity.mainExecutorCompat()) { if (!closed) main.loadUrl(page.url) }
        } else {
            post { onFailure(activity.getString(R.string.webview_old)) }
        }
    }

    /** 返回键：先关新窗口，再退网页自己的历史。都没有就返回 false。 */
    fun goBack(): Boolean {
        val top = pages.last()
        when {
            top.canGoBack() -> top.goBack()
            pages.size > 1 -> close(top)
            else -> return false
        }
        return true
    }

    /**
     * Google 不许在 App 的网页里登录，所以在浏览器里登录，拿一次性的码回来换登录状态。
     * 码只有和留在这里的口令一起才有用，被别的 App 截走也没事。
     */
    private fun signIn(login: Uri) {
        val verifier = base64Url(ByteArray(32).also(SecureRandom()::nextBytes))
        val challenge = base64Url(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray()))
        signingIn = verifier to login.getQueryParameter("next")
        openTab(login.buildUpon().appendQueryParameter("app", challenge).toString())
    }

    /** 浏览器里登录完了，带着 [code] 回来。 */
    fun signedIn(code: String) {
        val (verifier, next) = signingIn ?: return
        signingIn = null
        val url = home.buildUpon().path("/auth/app").appendQueryParameter("code", code).appendQueryParameter("verifier", verifier)
        if (next != null) url.appendQueryParameter("next", next)
        pages.first().loadUrl(url.toString())
    }

    private fun base64Url(bytes: ByteArray) = Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING)

    fun handOverCookie() {
        val cookies = CookieManager.getInstance().getCookie(page.url).orEmpty().split(';').map { it.trim() }
        onCookie(cookies.firstOrNull { it.startsWith("komo_session=") }.orEmpty())
        keepCookies()
    }

    /** 系统攒半分钟才把 cookie 写下来，这之前 App 被划掉，登录就丢了。 */
    fun keepCookies() = CookieManager.getInstance().flush()

    fun destroy() {
        closed = true
        keepCookies()
        while (pages.isNotEmpty()) close(pages.last())
    }

    private fun close(web: WebView) {
        pages.remove(web)
        removeView(web)
        web.destroy()
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun open(): WebView = WebView(activity).also { web ->
        web.settings.javaScriptEnabled = true
        web.settings.domStorageEnabled = true
        // 设备列表里靠它认出是 App。
        web.settings.userAgentString += " KomoApp/1"
        web.settings.mediaPlaybackRequiresUserGesture = false
        web.settings.setSupportMultipleWindows(true)
        web.settings.javaScriptCanOpenWindowsAutomatically = true
        // 系统字号由网页里的设置代替：放大文字会撑坏网页的布局。
        web.settings.textZoom = 100
        web.settings.allowFileAccess = false
        web.settings.allowContentAccess = false
        web.setBackgroundColor(activity.getColor(R.color.surface))
        web.overScrollMode = OVER_SCROLL_NEVER
        web.webViewClient = Client()
        web.webChromeClient = Chrome()
        if (pages.isEmpty() && WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
            WebViewCompat.addWebMessageListener(web, "komoThemeColor", setOf("${home.scheme}://${home.encodedAuthority}")) { _, message, _, _, _ ->
                runCatching { Color.parseColor(message.data) }.onSuccess(onThemeColor)
            }
        }
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
        addView(web, LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        pages += web
    }

    private fun isKomo(target: Uri) = target.scheme == home.scheme && target.encodedAuthority == home.encodedAuthority

    private fun openOutside(target: Uri) {
        try {
            activity.startActivity(Intent(Intent.ACTION_VIEW, target).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(activity, R.string.no_browser, Toast.LENGTH_SHORT).show()
        }
    }

    private inner class Client : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            if (request.isForMainFrame && isKomo(request.url) && request.url.path == "/auth/login") {
                signIn(request.url)
                return true
            }
            if (!request.isForMainFrame || isKomo(request.url) || request.url.scheme == "about") return false
            openOutside(request.url)
            // 只为打开外面的地址而开的新窗口，本身没有内容。
            if (view !== pages.first() && view.url.let { it == null || it == "about:blank" }) post { if (view in pages) close(view) }
            return true
        }

        /** 在网页的后台线程上调。 */
        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
            if (!request.isForMainFrame || request.url != home) return null
            val html = saved.getAndSet(null) ?: return null
            return WebResourceResponse("text/html", "utf-8", 200, "OK", mapOf("Referrer-Policy" to "no-referrer"), html.byteInputStream())
        }

        /** 只把口令交给自己的代理，别的登录框一概取消。 */
        override fun onReceivedHttpAuthRequest(view: WebView, handler: HttpAuthHandler, host: String, realm: String) {
            if (host == page.proxy.host && realm == "komo") handler.proceed(page.proxy.username, page.proxy.password) else handler.cancel()
        }

        override fun onPageFinished(view: WebView, url: String) {
            if (view !== pages.firstOrNull()) return
            view.evaluateJavascript(WATCH_THEME_COLOR, null)
            handOverCookie()
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (view === pages.firstOrNull() && request.isForMainFrame) onFailure(activity.getString(R.string.unreachable, error.description))
        }

        override fun onReceivedHttpError(view: WebView, request: WebResourceRequest, response: WebResourceResponse) {
            if (view !== pages.firstOrNull() || !request.isForMainFrame) return
            if (response.statusCode == 403) onFailure(activity.getString(R.string.address_refused))
            else if (response.statusCode >= 500) onFailure(activity.getString(R.string.no_answer))
        }

        /** 默认取消之后不会再报错，页面就停在空白上。 */
        @SuppressLint("WebViewClientOnReceivedSslError")
        override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
            // 模拟器检查用的假 Komo 是自己签的证书。
            if (Tailnet.testRoots != null) return handler.proceed()
            handler.cancel()
            if (view === pages.firstOrNull()) onFailure(activity.getString(R.string.unreachable, "SSL ${error.primaryError}"))
        }

        /** 内存紧张时系统会收走网页进程；不处理的话整个 App 跟着退出。 */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            if (!closed) onGone()
            return true
        }
    }

    private inner class Chrome : WebChromeClient() {
        /** 新窗口：外面的地址交给系统浏览器；Komo 自己的系统浏览器连不到，在上面盖一层打开。 */
        override fun onCreateWindow(view: WebView, isDialog: Boolean, isUserGesture: Boolean, result: Message): Boolean {
            (result.obj as WebView.WebViewTransport).webView = open()
            result.sendToTarget()
            return true
        }

        override fun onCloseWindow(window: WebView) {
            if (window in pages.drop(1)) close(window)
        }

        override fun onShowFileChooser(web: WebView, result: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
            val intent = Intent(Intent.ACTION_GET_CONTENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, params.mode == FileChooserParams.MODE_OPEN_MULTIPLE)
            val types = params.acceptTypes.filter { '/' in it }
            if (types.isNotEmpty()) intent.putExtra(Intent.EXTRA_MIME_TYPES, types.toTypedArray())
            pickFiles(intent, result)
            return true
        }
    }

    private companion object {
        const val WATCH_THEME_COLOR = """
            (() => {
              if (!window.komoThemeColor || window.komoThemeColorWatched) return;
              window.komoThemeColorWatched = true;
              const send = () => {
                const color = document.querySelector('meta[name="theme-color"]')?.content;
                if (color) komoThemeColor.postMessage(color);
              };
              new MutationObserver(send).observe(document.head, { subtree: true, childList: true, attributes: true, attributeFilter: ["content"] });
              send();
            })()"""
    }
}

private fun Activity.mainExecutorCompat() = java.util.concurrent.Executor { runOnUiThread(it) }
