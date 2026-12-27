#!/usr/bin/env bash
# 编译 komo-tailscale（内置的 Tailscale，源码在 tailscale/，docs/komo_bot.md §13.1）。
#
#   scripts/build-tailscale.sh 输出文件 [缓存目录]
#
# 机器上有够新的 Go 就用它；没有的话，从 Go 官方的模块代理下一份固定版本的工具链，核对 sha256 后放进
# 缓存目录（默认 target/komo-tailscale），不往系统里装东西。交叉编译照常设 GOOS / GOARCH。
# 发布流水线与 scripts/install-local.sh 都走这里。
set -euo pipefail

[ $# -ge 1 ] || { echo "用法：scripts/build-tailscale.sh 输出文件 [缓存目录]" >&2; exit 2; }
root="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$(dirname "$1")"
output="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
cache="${2:-${CARGO_TARGET_DIR:-${root}/target}/komo-tailscale}"

GO_VERSION=1.27.5
# 前一个连不上就换后一个；自己设过 GOPROXY 的照用自己的。
proxies="https://proxy.golang.org https://goproxy.cn"

# 本机的 Go 满足 tailscale/go.mod 要的版本吗。1.21 起的 Go 会自己换到够新的工具链。
usable_go() {
  command -v go >/dev/null 2>&1 || return 1
  local version
  version="$(cd "${root}/tailscale" && go env GOVERSION 2>/dev/null)" || return 1
  version="${version#go1.}"
  version="${version%%[!0-9]*}"
  [ -n "${version}" ] && [ "${version}" -ge 27 ]
}

sha256() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1"; else sha256sum "$1"; fi | awk '{print $1}'
}

download_go() {
  local os arch sum
  case "$(uname -s)" in Darwin) os=darwin ;; Linux) os=linux ;; *) echo "没有适合 $(uname -s) 的 Go，先自己装一个" >&2; return 1 ;; esac
  case "$(uname -m)" in arm64|aarch64) arch=arm64 ;; x86_64|amd64) arch=amd64 ;; *) echo "没有适合 $(uname -m) 的 Go，先自己装一个" >&2; return 1 ;; esac
  case "${os}-${arch}" in
    darwin-arm64) sum=1d2284c0d7ad8581c9013f112bbcf7d5d920bb1eaaf81c504acc11f0b9d536a0 ;;
    darwin-amd64) sum=a81f9857a8c0b7894dea9881dadd966e6e30289f90d607138d4e6fe35d92eb8b ;;
    linux-arm64) sum=925e6c32e83fc4081e5728484cfb43feefb530e39d38ee355a9753dba7d0993e ;;
    linux-amd64) sum=4759eb3a2fe575e774414e1d470f4ba6306dabcd41721064d788ef09836a1476 ;;
  esac
  local name="v0.0.1-go${GO_VERSION}.${os}-${arch}"
  goroot="${cache}/golang.org/toolchain@${name}"
  if [ ! -f "${goroot}/.ready" ]; then
    echo "    下载 Go ${GO_VERSION}（约 75 MB，只在第一次）"
    mkdir -p "${cache}"
    local zip="${cache}/go.zip" proxy got=0
    for proxy in ${proxies}; do
      if curl -fsSL --connect-timeout 10 --retry 2 -o "${zip}" "${proxy}/golang.org/toolchain/@v/${name}.zip" &&
        [ "$(sha256 "${zip}")" = "${sum}" ]; then
        got=1
        break
      fi
    done
    [ "${got}" = 1 ] || { rm -f "${zip}"; echo "Go 没下成（或校验和对不上）" >&2; return 1; }
    rm -rf "${goroot}"
    unzip -q "${zip}" -d "${cache}" || return 1
    # 模块压缩包不带可执行位。
    chmod +x "${goroot}"/bin/* "${goroot}"/pkg/tool/*/* || return 1
    rm -f "${zip}"
    touch "${goroot}/.ready"
  fi
  export PATH="${goroot}/bin:${PATH}" GOROOT="${goroot}" GOTOOLCHAIN=local
  # 依赖和编译缓存也留在这里；-modcacherw 让整个目录能被直接删掉。
  export GOPATH="${cache}/go" GOCACHE="${cache}/build" GOFLAGS="${GOFLAGS:-} -modcacherw"
}

usable_go_with_proxy() {
  # 默认的代理在有些网络里连不上，多给一个后备。
  if [ -z "${GOPROXY:-}" ] && { ! command -v go >/dev/null 2>&1 || [ "$(go env GOPROXY)" = "https://proxy.golang.org,direct" ]; }; then
    export GOPROXY="${proxies// /|}|direct"
  fi
  usable_go
}

usable_go_with_proxy || download_go
cd "${root}/tailscale"
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o "${output}" .
