package dev.komo.android

import java.io.File
import org.json.JSONObject

/** 联网那部分的 Kotlin 一侧。每个调用都可能等网络，不要在主线程调。实现在 `apps/ios/tailnet/`。 */
object Tailnet {
    data class Proxy(val host: String, val port: Int, val username: String, val password: String)
    class Failure(message: String) : Exception(message)

    /** 模拟器检查用的假 Komo 的根证书（scripts/emulator-check.sh），平时是空的。 */
    var testRoots: File? = null

    init {
        System.loadLibrary("komotailnet")
    }

    private fun account(url: String) = JSONObject().put("url", url).put("ca_file", testRoots?.path).toString().toByteArray()

    /** 去这个地址的本机代理；没有或断掉了就重开。 */
    fun proxy(url: String): Proxy = (call(nativeAccountProxy(account(url))) as JSONObject).run {
        Proxy(getString("host"), getInt("port"), getString("username"), getString("password"))
    }

    fun isKomo(url: String) = call(nativeAccountCheck(account(url))) as Boolean
    fun page() = call(nativeAccountPage()) as String
    /** Komo 换到的公开地址，没换就是空的。 */
    fun newAddress() = (call(nativeAccountNewAddress()) as String).ifEmpty { null }

    /** 交出网页的登录 cookie，底下拿它去连直连；空的是没登录。 */
    fun signedIn(cookie: String) { call(nativeAccountSignedIn(cookie.toByteArray())) }
    fun pause() { call(nativeAccountPause()) }
    fun networkMoved() { call(nativeAccountNetworkMoved()) }

    private fun call(reply: ByteArray): Any {
        val body = JSONObject(String(reply))
        if (body.has("error")) throw Failure(body.getString("error"))
        return body.get("ok")
    }

    @JvmStatic private external fun nativeAccountProxy(config: ByteArray): ByteArray
    @JvmStatic private external fun nativeAccountCheck(config: ByteArray): ByteArray
    @JvmStatic private external fun nativeAccountPage(): ByteArray
    @JvmStatic private external fun nativeAccountNewAddress(): ByteArray
    @JvmStatic private external fun nativeAccountSignedIn(cookie: ByteArray): ByteArray
    @JvmStatic private external fun nativeAccountPause(): ByteArray
    @JvmStatic private external fun nativeAccountNetworkMoved(): ByteArray
}
