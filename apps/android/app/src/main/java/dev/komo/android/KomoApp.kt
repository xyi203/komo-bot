package dev.komo.android

import android.app.Application

/** 联网的过程跟着进程走，不跟着界面走：转屏、换深浅色时界面会重建，连接不用重来。 */
class KomoApp : Application() {
    val connection by lazy { Connection(this) }
}
