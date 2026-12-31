package dev.komo.android

import org.json.JSONArray
import org.json.JSONObject

/** 内置 Tailscale 的 Kotlin 一侧。每个调用都可能等网络，不要在主线程调。实现在 `apps/ios/tailnet/`。 */
object Tailnet {
    enum class State { STARTING, SIGNED_OUT, NEEDS_APPROVAL, READY }

    data class Status(val state: State, val authUrl: String?)
    data class Computer(val name: String, val url: String)
    data class Proxy(val host: String, val port: Int, val username: String, val password: String)
    class Failure(message: String) : Exception(message)

    init {
        System.loadLibrary("komotailnet")
    }

    fun start(dir: String, hostname: String, testing: JSONObject?) {
        val config = JSONObject().put("dir", dir).put("hostname", hostname).put("http_proxy", true)
        testing?.keys()?.forEach { config.put(it, testing.get(it)) }
        call(nativeStart(config.toString().toByteArray()))
    }

    fun status(): Status {
        val status = call(nativeStatus()) as JSONObject
        return Status(State.valueOf(status.getString("state").uppercase()), status.optString("auth_url").ifEmpty { null })
    }

    fun login() { call(nativeLogin()) }
    fun logout() { call(nativeLogout()) }
    fun resume() { call(nativeResume()) }
    fun networkChanged(name: String) { call(nativeNetworkChanged(name.toByteArray())) }

    fun find(): List<Computer> {
        val found = call(nativeFind()) as JSONArray
        return List(found.length()) { found.getJSONObject(it).run { Computer(getString("name"), getString("url")) } }
    }

    /** 把代理对准这台 Komo；没有或断掉了就重开。 */
    fun proxy(url: String): Proxy = (call(nativeProxy(url.toByteArray())) as JSONObject).run {
        Proxy(getString("host"), getInt("port"), getString("username"), getString("password"))
    }

    /** Komo 的首页 HTML。 */
    fun page(url: String) = call(nativePage(url.toByteArray())) as String

    private fun call(reply: ByteArray): Any {
        val body = JSONObject(String(reply))
        if (body.has("error")) throw Failure(body.getString("error"))
        return body.get("ok")
    }

    @JvmStatic private external fun nativeStart(config: ByteArray): ByteArray
    @JvmStatic private external fun nativeStatus(): ByteArray
    @JvmStatic private external fun nativeLogin(): ByteArray
    @JvmStatic private external fun nativeLogout(): ByteArray
    @JvmStatic private external fun nativeFind(): ByteArray
    @JvmStatic private external fun nativeProxy(target: ByteArray): ByteArray
    @JvmStatic private external fun nativePage(target: ByteArray): ByteArray
    @JvmStatic private external fun nativeResume(): ByteArray
    @JvmStatic private external fun nativeNetworkChanged(name: ByteArray): ByteArray
}
