# Komo iPhone App

打开 Komo 手机网页的薄壳：用账号登录，登录后自动和 Komo 直连。Komo 要有公开地址。
设计见 [`docs/clients.md`](../../docs/clients.md) §5。

## 装到自己的 iPhone

要 iOS 17 以上、一台 Mac、一个普通 Apple 账号，不用付费。

1. Mac 上从 App Store 装 [Xcode](https://apps.apple.com/app/xcode/id497799835)，再运行 `brew install go`。
2. 用 Xcode 打开 `apps/ios/Komo.xcodeproj`。在 Komo › Signing & Capabilities 里登录 Apple 账号，Team 选自己的 Personal Team。
   提示标识符被占用时，把 Bundle Identifier 改成别的，比如 `dev.komo.ios.<你的名字>`。
3. iPhone 用线连上 Mac，在 Xcode 顶上选中它，点运行。第一次会要你在 iPhone 上打开“设置 › 隐私与安全性 › 开发者模式”，
   并在“设置 › 通用 › VPN 与设备管理”里信任自己的证书。
4. 打开 App，填 Komo 的公开地址，用账号登录。

想打开就是登录页、不用填地址（App 里也就不能改了），编译前建 `apps/address.xcconfig`（不进 Git，两个 App 共用）：

```
KOMO_ADDRESS = komo.example.com
```

**免费账号装的 App 7 天后打不开**，要连 Mac 再点一次运行。覆盖安装会留着登录状态，不要先删 App。
付费的 Apple Developer Program 没有这个限制。

没有预先写入地址的，长按 App 图标可以换一台电脑。退出登录在网页的设置里。

## 开发

- `tailnet/`：Go 写的联网部分，编成静态库。`go test ./...` 用真的 `komo-direct` 和假的 Komo 在本机测。
- `Komo/`：Swift 外壳。
- `scripts/simulator-check.sh`：在模拟器里走完打开网页、退到后台再回来、杀掉重开。登录要自己点一遍。
