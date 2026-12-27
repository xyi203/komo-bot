# Komo iPhone App

内置 Tailscale 的薄壳：登录一次，自动找到电脑上的 Komo，打开它的手机网页。设计见 [`docs/clients.md`](../../docs/clients.md) §5。

## 装到自己的 iPhone

要 iOS 17 以上、一台 Mac、一个普通 Apple 账号，不用付费。

1. Mac 上从 App Store 装 [Xcode](https://apps.apple.com/app/xcode/id497799835)，再运行 `brew install go`。
2. 电脑上的 Komo 打开“设置 › 通用 › 用手机访问”。
3. 用 Xcode 打开 `apps/ios/Komo.xcodeproj`。在 Komo › Signing & Capabilities 里登录 Apple 账号，Team 选自己的 Personal Team。
   提示标识符被占用时，把 Bundle Identifier 改成别的，比如 `dev.komo.ios.<你的名字>`。
4. iPhone 用线连上 Mac，在 Xcode 顶上选中它，点运行。第一次会要你在 iPhone 上打开“设置 › 隐私与安全性 › 开发者模式”，
   并在“设置 › 通用 › VPN 与设备管理”里信任自己的证书。
5. 打开 App，点“登录 Tailscale”，用电脑上 Komo 登录的那个账号。

**免费账号装的 App 7 天后打不开**，要连 Mac 再点一次运行。覆盖安装会留着登录状态，不要先删 App。
付费的 Apple Developer Program 没有这个限制。

长按 App 图标可以换一台电脑或退出登录。

## 开发

- `tailnet/`：Go 写的联网部分，编成静态库。`go test ./...` 在本机的模拟网络里测，不碰真的 Tailscale。
- `Komo/`：Swift 外壳。
- `scripts/simulator-check.sh`：在模拟器里走完登录、打开网页、退到后台再回来、杀掉重开。
