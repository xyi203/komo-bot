package dev.komo.android

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.os.Handler
import android.os.Looper
import android.webkit.WebStorage
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONObject

/** 从打开 App 到看见网页的整个过程：联网、登录、找到电脑、开代理。除 [run] 里的代码外都在主线程。 */
class Connection(private val context: Context) {
    sealed interface Phase {
        data object Connecting : Phase
        /** 地址要等 Tailscale 给，刚开始是空的。 */
        data class SignedOut(val url: String?) : Phase
        data object NeedsApproval : Phase
        data object Searching : Phase
        /** 空的就是没找到。 */
        data class Choosing(val computers: List<Tailnet.Computer>) : Phase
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
    /** 系统当前的默认网卡，断网时为空。 */
    @Volatile private var network = ""
    private val settings = context.getSharedPreferences("komo", Context.MODE_PRIVATE)

    private var saved: String?
        get() = settings.getString("url", null)
        set(value) {
            if (value != saved) settings.edit().putString("url", value).remove("page").apply()
        }

    /** 上次存下的首页。有它就先开网页，连上网之前的请求在代理那边等着。 */
    val page: String? get() = settings.getString("page", null)

    /** 第一次打开界面时连；已经在连或连上了就不动。 */
    fun startOnce() {
        if (started) return
        watchNetwork()
        start()
    }

    fun start(choosing: Boolean = false) {
        started = true
        run {
            show(Phase.Connecting)
            connect()
            val url = saved
            if (url != null && !choosing) {
                if (page != null) browse(url)
                keep(url)
            } else {
                waitUntilReady()
                search(openOnlyOne = !choosing)
            }
        }
    }

    /** 换一台电脑：只找到一台也停下来让人看，不自动打开。 */
    fun choose() = start(choosing = true)

    fun open(computer: Tailnet.Computer) = run {
        browse(computer.url)
        saved = computer.url
        savePage(computer.url)
    }

    fun signOut() = run {
        show(Phase.Connecting)
        saved = null
        // 网页在这台手机上存了对话。
        main.post { WebStorage.getInstance().deleteAllData() }
        Tailnet.logout()
        check()
        main.post { start() }
    }

    /** 网页打不开。登录可能到期了，也可能只是电脑睡了。 */
    fun pageFailed(message: String) {
        if (phase !is Phase.Browsing) return
        run {
            show(Phase.Connecting)
            if (waitUntilReady()) main.post { start() } else show(Phase.Failed(message))
        }
    }

    /** 回到前台：后台时网络可能换过，套接字可能被收走。代理没变的话 [phase] 不变，网页原地接着用。 */
    fun resume() {
        val browsing = phase as? Phase.Browsing ?: return
        run {
            runCatching { Tailnet.resume() }
            browse(browsing.url)
            keep(browsing.url)
        }
    }

    // region 后台线程上的过程

    private class Cancelled : Exception()

    /** 一次只有一个过程算数：开始新的，旧的在下一次 [check] 时停下。 */
    private inner class Run(private val id: Int) {
        fun check() {
            if (id != generation.get()) throw Cancelled()
        }

        fun sleep(millis: Long) {
            check()
            Thread.sleep(millis)
            check()
        }

        fun show(next: Phase) {
            check()
            main.post {
                if (id != generation.get() || phase == next) return@post
                phase = next
                onChange?.invoke()
            }
        }

        fun connect() {
            val dir = File(context.filesDir, "tailnet").apply { mkdirs() }
            Tailnet.start(dir.path, "komo-android", if (BuildConfig.DEBUG) testing() else null)
            // 启动之前系统报来的网卡，那时还没处可说。
            Tailnet.networkChanged(network)
            check()
        }

        /** 给模拟器检查用（scripts/emulator-check.sh）：连到模拟的网络，认它的证书。 */
        private fun testing(): JSONObject? {
            val control = File(context.filesDir, "control-url").takeIf { it.exists() } ?: return null
            return JSONObject().put("control_url", control.readText().trim()).put("ca_file", File(context.filesDir, "ca.pem").path)
        }

        fun browse(url: String) = show(Phase.Browsing(url, Tailnet.proxy(url)))

        /** 等连上，中途要登录就换成登录页；连上后把首页存一份新的。 */
        fun keep(url: String) {
            waitUntilReady()
            browse(url)
            savePage(url)
        }

        fun savePage(url: String) {
            val html = runCatching { Tailnet.page(url) }.getOrNull() ?: return
            check()
            settings.edit().putString("page", html).apply()
        }

        fun search(openOnlyOne: Boolean) {
            show(Phase.Searching)
            // 刚联网时别的设备可能还没显示在线；电脑刚打开开关时证书也要等一会儿。
            repeat(4) { attempt ->
                if (attempt > 0) sleep(2000)
                val found = Tailnet.find()
                check()
                if (found.size == 1 && openOnlyOne) {
                    browse(found[0].url)
                    saved = found[0].url
                    savePage(found[0].url)
                    return
                }
                if (found.isNotEmpty()) return show(Phase.Choosing(found))
            }
            show(Phase.Choosing(emptyList()))
        }

        /** 返回是不是等过；一问就连着的是 false。 */
        fun waitUntilReady(): Boolean {
            var held = false
            var waited = 0
            var failures = 0
            while (true) {
                val status = try {
                    Tailnet.status().also { failures = 0 }
                } catch (error: Tailnet.Failure) {
                    // 手机刚醒来时偶尔答得慢，一次超时不算连不上。
                    if (++failures > 5) throw error
                    Tailnet.Status(Tailnet.State.STARTING, null)
                }
                when (status.state) {
                    Tailnet.State.READY -> return held.also { check() }
                    Tailnet.State.STARTING -> {}
                    Tailnet.State.NEEDS_APPROVAL -> show(Phase.NeedsApproval)
                    Tailnet.State.SIGNED_OUT -> {
                        show(Phase.SignedOut(status.authUrl))
                        if (BuildConfig.DEBUG) status.authUrl?.let { File(context.filesDir, "auth-url").writeText(it) }
                        // 第一次启动会自己要登录地址；登录到期的要我们开口。
                        if (status.authUrl == null && ++waited % 10 == 5) Tailnet.login()
                    }
                }
                held = true
                sleep(500)
            }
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

    /** 内置的 Tailscale 在安卓上收不到网络变化，Wi-Fi 和流量互换时要告诉它。 */
    private fun watchNetwork() {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        val telling = Executors.newSingleThreadExecutor()
        fun changed(name: String) {
            if (name == network) return
            network = name
            // 还没启动时会报错；启动后 connect 会再说一遍。
            telling.execute { runCatching { Tailnet.networkChanged(name) } }
        }
        manager.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = changed(properties.interfaceName.orEmpty())
            override fun onLost(network: Network) = changed("")
        })
    }
}
