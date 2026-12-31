package dev.komo.android

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.drawable.Icon
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.os.Handler
import android.os.Looper
import java.io.File
import java.net.URI
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger

/**
 * 从打开 App 到看见网页的整个过程：知道 Komo 的地址，就打开它的网页，在里面用账号登录。
 * 除 [run] 里的代码外都在主线程。
 */
class Connection(private val context: Context) {
    sealed interface Phase {
        /** 填 Komo 的地址，只有没预先写入地址的包才有。[problem] 是上一次没成的原因。 */
        data class Welcome(val problem: String?) : Phase
        data object Connecting : Phase
        data class Browsing(val url: String, val proxy: Tailnet.Proxy) : Phase
        data class Failed(val reason: String) : Phase
    }

    var phase: Phase = Phase.Connecting
        private set
    var onChange: (() -> Unit)? = null

    private val main = Handler(Looper.getMainLooper())
    private val background = Executors.newCachedThreadPool()
    private val generation = AtomicInteger()
    private var started = false
    /** 系统当前的默认网卡，断网时是空字，还没报来时是 null。 */
    private var network: String? = null
    private val settings = context.getSharedPreferences("komo", Context.MODE_PRIVATE)

    /** 预先写进安装包的地址（`apps/address.xcconfig`），没写就是空的。 */
    val preset: String? = normalize(BuildConfig.KOMO_ADDRESS)

    /** Komo 的地址。只存和预先写入的不一样的：人填的，或者 Komo 说自己换到了的。 */
    var address: String?
        get() = settings.getString("account", null) ?: preset
        private set(value) {
            if (value == address) return
            settings.edit().putString("account", value.takeIf { it != preset }).remove("page").apply()
        }

    /** 上次存下的首页。有它就先开网页，连上网之前的请求在代理那边等着。 */
    val page: String? get() = settings.getString("page", null)

    /** 第一次打开界面时连；已经在连或连上了就不动。 */
    fun startOnce() {
        if (started) return
        started = true
        if (BuildConfig.DEBUG) Tailnet.testRoots = File(context.filesDir, "ca.pem").takeIf { it.exists() }
        // 以前内置 Tailscale 时存的设备私钥。
        background.execute { File(context.filesDir, "tailnet").deleteRecursively() }
        offerSwitching()
        watchNetwork()
        start()
    }

    fun start() {
        val url = address ?: return welcome()
        val opening = phase !is Phase.Browsing
        run {
            if (opening) show(Phase.Connecting)
            browse(url)
            runCatching { Tailnet.page() }.onSuccess {
                check()
                settings.edit().putString("page", it).apply()
            }
            // 先画的是存下的首页，网页自己不会报打不开。
            if (returnToPreset(url)) return@run
            // 正开着的不打断，下次打开或回到前台时换过去。
            val next = runCatching { Tailnet.newAddress() }.getOrNull() ?: return@run
            check()
            address = next
        }
    }

    /** 填地址的那一页。 */
    fun welcome() = run { show(Phase.Welcome(null)) }

    /** 填好了地址。确认那头真是 Komo 才记下来。 */
    fun connectTo(text: String) = run {
        val url = normalize(text) ?: return@run show(Phase.Welcome(context.getString(R.string.address_wrong)))
        show(Phase.Connecting)
        if (!Tailnet.isKomo(url)) return@run show(Phase.Welcome(context.getString(R.string.address_none)))
        check()
        address = url
        main.post { start() }
    }

    /** 网页的登录 cookie，或者没登录时的空。直连靠它去连。 */
    fun signedIn(cookie: String) = background.execute { runCatching { Tailnet.signedIn(cookie) } }

    /** 退到后台：收起直连。回来时网页交 cookie 就会重连。 */
    fun pause() = background.execute { runCatching { Tailnet.pause() } }

    fun pageFailed(message: String) {
        val url = (phase as? Phase.Browsing ?: return).url
        run { if (!returnToPreset(url)) show(Phase.Failed(message)) }
    }

    /** 回到前台：后台时网络可能换过，套接字可能被收走。代理没变的话 [phase] 不变，网页原地接着用。 */
    fun resume() {
        if (phase is Phase.Browsing) start()
    }

    /** 没写协议的补上 https。登录要用 cookie，不接受没加密的地址。 */
    private fun normalize(address: String): String? = runCatching {
        val text = address.trim()
        val uri = URI(if ("://" in text) text else "https://$text")
        val port = if (uri.port > 0) ":${uri.port}" else ""
        if (uri.scheme.equals("https", ignoreCase = true) && !uri.host.isNullOrEmpty()) "https://${uri.host.lowercase()}$port/" else null
    }.getOrNull()

    /** 长按图标的「换一台电脑」：网页占满整个屏幕，外壳自己的操作只能从这里进。预先写入了地址的不给换，也就没有这一项。 */
    private fun offerSwitching() {
        val item = ShortcutInfo.Builder(context, "choose")
            .setShortLabel(context.getString(R.string.switch_computer))
            .setIcon(Icon.createWithResource(context, R.mipmap.icon))
            .setIntent(Intent(MainActivity.CHOOSE, null, context, MainActivity::class.java))
            .build()
        context.getSystemService(ShortcutManager::class.java).setDynamicShortcuts(if (preset == null) listOf(item) else emptyList())
    }

    // region 后台线程上的过程

    private class Cancelled : Exception()

    /** 一次只有一个过程算数：开始新的，旧的在下一次 [check] 时停下。 */
    private inner class Run(private val id: Int) {
        fun check() {
            if (id != generation.get()) throw Cancelled()
        }

        fun show(next: Phase) {
            check()
            main.post {
                if (id != generation.get() || phase == next) return@post
                phase = next
                onChange?.invoke()
            }
        }

        fun browse(url: String) = show(Phase.Browsing(url, Tailnet.proxy(url)))

        /** Komo 给过的地址不能用了，回到预先写入的那个。返回是不是回去了。 */
        fun returnToPreset(url: String): Boolean {
            if (preset == null || url == preset || Tailnet.isKomo(url) || !Tailnet.isKomo(preset)) return false
            check()
            address = preset
            main.post { start() }
            return true
        }
    }

    private fun run(body: Run.() -> Unit) {
        val run = Run(generation.incrementAndGet())
        background.execute {
            try {
                run.body()
            } catch (_: Cancelled) {
            } catch (error: Exception) {
                try {
                    run.show(Phase.Failed(error.message ?: error.toString()))
                } catch (_: Cancelled) {
                }
            }
        }
    }

    // endregion

    /** Wi-Fi 和流量互换时，旧的直连走的是旧网络，要重新来。 */
    private fun watchNetwork() {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        fun changed(name: String) {
            if (name == network) return
            val first = network == null
            network = name
            if (!first && name.isNotEmpty()) background.execute { runCatching { Tailnet.networkMoved() } }
        }
        manager.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = changed(properties.interfaceName.orEmpty())
            override fun onLost(network: Network) = changed("")
        })
    }
}
