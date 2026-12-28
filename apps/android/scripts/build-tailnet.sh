#!/usr/bin/env bash
# 把 ../ios/tailnet 编成安卓的动态库：build-tailnet.sh <abi>…。由 Gradle 调用，环境变量都是它给的。
set -euo pipefail

# 从 Android Studio 里编时，PATH 里没有 Homebrew 和官方安装包的位置。
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:/usr/local/go/bin:$HOME/.homebrew/bin"
if ! command -v go >/dev/null; then
  echo "error: 没找到 Go。先装 Go（Mac 上运行 brew install go），再重新编译。" >&2
  exit 1
fi

bin="$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)"
cd "$(dirname "$0")/../../ios/tailnet"
for abi in "$@"; do
  case "$abi" in
    arm64-v8a) arch=arm64 triple=aarch64-linux-android ;;
    x86_64) arch=amd64 triple=x86_64-linux-android ;;
    *) echo "error: 不认识的架构 $abi" >&2; exit 1 ;;
  esac
  mkdir -p "$OUT/$abi"
  # 安卓 15 起有内存页 16 KB 的手机，动态库要按这个大小对齐。
  GOOS=android GOARCH="$arch" CGO_ENABLED=1 CC="$bin/$triple$ANDROID_API-clang" \
    go build -trimpath -buildmode=c-shared \
    -ldflags='-s -w -extldflags "-Wl,-z,max-page-size=16384 -Wl,-soname,libkomotailnet.so"' \
    -o "$OUT/$abi/libkomotailnet.so" ./capi
done
