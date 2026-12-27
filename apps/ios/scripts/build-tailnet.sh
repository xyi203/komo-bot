#!/usr/bin/env bash
# 把 tailnet/ 编成 App 链接的静态库。由 Xcode 在编 Swift 之前调用，环境变量都是 Xcode 给的。
set -euo pipefail

# Xcode 的 PATH 里没有 Homebrew 和官方安装包的位置。
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:/usr/local/go/bin:$HOME/.homebrew/bin"
if ! command -v go >/dev/null; then
  echo "error: 没找到 Go。先运行 brew install go，再重新编译。" >&2
  exit 1
fi

target="arm64-apple-ios${IPHONEOS_DEPLOYMENT_TARGET}"
[ "$PLATFORM_NAME" = iphonesimulator ] && target="$target-simulator"
sdk="$(xcrun --sdk "$PLATFORM_NAME" --show-sdk-path)"
out="$BUILT_PRODUCTS_DIR/tailnet"
mkdir -p "$out"

cd "$SRCROOT/tailnet"
env -u SDKROOT \
  GOOS=ios GOARCH=arm64 CGO_ENABLED=1 \
  CC="$(xcrun --sdk "$PLATFORM_NAME" --find clang) -target $target -isysroot $sdk" \
  go build -trimpath -ldflags=-w -buildmode=c-archive -o "$out/libkomotailnet.a" ./capi
printf 'module KomoTailnet {\n  header "libkomotailnet.h"\n  export *\n}\n' >"$out/module.modulemap"
