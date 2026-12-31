package dev.komo.android

import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.webkit.ValueCallback
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.Toast
import android.window.OnBackInvokedDispatcher
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsCompat.Type
import dev.komo.android.Connection.Phase

/** 网页开着就是网页，其余时候是连接页。 */
class MainActivity : Activity() {
    private val connection get() = (application as KomoApp).connection
    private lateinit var root: FrameLayout
    private var connect: ConnectView? = null
    private var web: WebPage? = null
    private var shown: Phase? = null
    private var signingIn = false
    private var visible = false
    private var pageOpened = 0L
    private var picking: ValueCallback<Array<Uri>>? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        root = FrameLayout(this)
        setContentView(root)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        if (Build.VERSION.SDK_INT >= 29) window.isNavigationBarContrastEnforced = false
        ViewCompat.setOnApplyWindowInsetsListener(root, ::layoutBars)
        if (Build.VERSION.SDK_INT >= 33) onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, ::back)
        connection.onChange = ::show
        // 重建界面时意图还是上次那个，不能再当成刚点的。
        if (state == null && intent.action == CHOOSE) connection.choose() else connection.startOnce()
        show()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.action == CHOOSE) connection.choose()
    }

    override fun onStart() {
        super.onStart()
        visible = true
        signingIn = false
        if (web == null) {
            shown = null
            show()
        }
        connection.resume()
    }

    override fun onStop() {
        visible = false
        super.onStop()
    }

    override fun onDestroy() {
        if (connection.onChange == ::show) connection.onChange = null
        picking?.onReceiveValue(null)
        web?.destroy()
        super.onDestroy()
    }

    private fun show() {
        val phase = connection.phase
        if (phase == shown) return
        shown = phase
        if (phase is Phase.Browsing) {
            web?.destroy()
            root.removeAllViews()
            connect = null
            pageOpened = SystemClock.elapsedRealtime()
            web = WebPage(this, phase, connection.page, connection::pageFailed, ::pageGone, ::matchBars, ::pickFiles).also { root.addView(it, MATCH_PARENT, MATCH_PARENT) }
        } else {
            if (connect == null) {
                web?.destroy()
                web = null
                root.removeAllViews()
                connect = ConnectView(this, connection, ::signIn).also { root.addView(it, MATCH_PARENT, MATCH_PARENT) }
                matchBars(getColor(R.color.surface))
            }
            connect?.show(phase)
        }
        ViewCompat.requestApplyInsets(root)
        // 登录完成后浏览器页自己收起来：它盖在这个界面上面，叫一声自己就回来了。
        if (signingIn && phase !is Phase.SignedOut) {
            signingIn = false
            if (!visible) startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
        }
    }

    /** 网页进程没了：在后台被收走的等回来再开；刚打开就崩溃的不反复试，停下来让人看。 */
    private fun pageGone() {
        root.post {
            web?.destroy()
            web = null
            root.removeAllViews()
            when {
                !visible -> {}
                SystemClock.elapsedRealtime() - pageOpened < 10_000 -> connection.pageFailed(getString(R.string.page_crashed))
                else -> {
                    shown = null
                    show()
                }
            }
        }
    }

    // region 状态栏、导航条和键盘

    /**
     * 网页自己用 safe-area-inset 留边，但旧的 WebView（144 之前）不会把系统栏告诉它，那时由外壳留出来。
     * 键盘一律由外壳让：各版本的 WebView 对键盘的处理都不一样。
     */
    private fun layoutBars(view: View, insets: WindowInsetsCompat): WindowInsetsCompat {
        val bars = insets.getInsets(Type.systemBars() or Type.displayCutout())
        val keyboard = insets.getInsets(Type.ime()).bottom
        val pageHandlesBars = web != null && webViewVersion() >= 144
        if (!pageHandlesBars) {
            view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, keyboard))
            return WindowInsetsCompat.CONSUMED
        }
        view.setPadding(0, 0, 0, keyboard)
        val builder = WindowInsetsCompat.Builder(insets).setInsets(Type.ime(), Insets.NONE)
        if (keyboard > 0) {
            // 键盘已经盖住导航条，网页不用再给它留边。
            for (type in listOf(Type.navigationBars(), Type.displayCutout(), Type.statusBars())) {
                val old = insets.getInsets(type)
                builder.setInsets(type, Insets.of(old.left, old.top, old.right, 0))
            }
        }
        return builder.build()
    }

    private fun webViewVersion() = WebView.getCurrentWebViewPackage()?.versionName?.substringBefore('.')?.toIntOrNull() ?: 0

    private fun matchBars(color: Int) {
        root.setBackgroundColor(color)
        val light = Color.luminance(color) > 0.5f
        WindowCompat.getInsetsController(window, root).run {
            isAppearanceLightStatusBars = light
            isAppearanceLightNavigationBars = light
        }
    }

    // endregion

    /** 登录页要用浏览器：Google 等账号不许在普通网页视图里登录。带上这个空会话，浏览器就开成盖在 App 上的一页。 */
    private fun signIn(url: String) {
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).putExtras(Bundle().apply { putBinder("android.support.customtabs.extra.SESSION", null) })
        intent.putExtra("androidx.browser.customtabs.extra.COLOR_SCHEME", if (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES) 2 else 1)
        try {
            startActivity(intent)
            signingIn = true
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, R.string.no_browser, Toast.LENGTH_SHORT).show()
        }
    }

    @Suppress("DEPRECATION")
    private fun pickFiles(intent: Intent, result: ValueCallback<Array<Uri>>) {
        picking?.onReceiveValue(null)
        picking = result
        try {
            startActivityForResult(intent, PICK)
        } catch (_: ActivityNotFoundException) {
            picking = null
            result.onReceiveValue(null)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(request, result, data)
        if (request != PICK) return
        val clip = data?.clipData
        val files = when {
            result != RESULT_OK -> null
            clip != null -> Array(clip.itemCount) { clip.getItemAt(it).uri }
            else -> data?.data?.let { arrayOf(it) }
        }
        picking?.onReceiveValue(files)
        picking = null
    }

    /** 只有安卓 12 及以下还走这里，往上走 onCreate 里登记的那个。 */
    @SuppressLint("GestureBackNavigation")
    @Deprecated("Deprecated in Java")
    override fun onBackPressed() = back()

    /** 退到头就收到后台，不结束：下次打开网页还在原处。 */
    private fun back() {
        if (web?.goBack() != true) moveTaskToBack(true)
    }

    private companion object {
        const val CHOOSE = "dev.komo.android.CHOOSE"
        const val PICK = 1
    }
}
