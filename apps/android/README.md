# Komo 安卓 App

和 [iPhone App](../ios/README.md) 是同一个东西：内置 Tailscale 的薄壳，登录一次，自动找到电脑上的 Komo，打开它的手机网页。
设计见 [`docs/clients.md`](../../docs/clients.md) §5。

## 装到自己的手机

要安卓 8 以上、64 位 ARM 的手机。不用应用商店，也没有过期时间。

1. 电脑上的 Komo 打开“设置 › 通用 › 用手机访问”。
2. 把 `app-release.apk` 传到手机上点开。第一次会要你允许这个来源安装应用。
3. 打开 App，点“登录 Tailscale”，用电脑上 Komo 登录的那个账号。

长按 App 图标可以换一台电脑或退出登录。更新时直接装新的 APK，登录状态会留着。

App 在后台时不联网，也没有系统通知。

## 编译

要 JDK 17 以上、Go，以及 Android SDK（装 Android Studio 就有）。第一次编译会自动下载缺的 SDK 和 NDK。

```bash
cd apps/android
./gradlew assembleRelease   # app/build/outputs/apk/release/app-release.apk
```

安卓只让同一把钥匙签的包覆盖安装。要长期更新就用自己的钥匙，在这个目录建 `signing.properties`（不进 Git）：

```properties
storeFile=/绝对路径/komo.jks
storePassword=…
keyAlias=komo
keyPassword=…
```

没有这个文件时用本机的调试钥匙，换一台电脑编出来的包就要先卸载再装。

## 目录

- `app/`：Kotlin 外壳。
- `../ios/tailnet/`：Go 写的联网部分，和 iPhone App 共用。`capi/jni_android.c` 把它接到 Kotlin。
- `scripts/build-tailnet.sh`：把它编成动态库，由 Gradle 调用。
- `scripts/emulator-check.sh`：在开着的模拟器里走完登录、打开网页、退到后台再回来、杀掉重开。
