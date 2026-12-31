#!/usr/bin/env bash
# 在已经开着的安卓模拟器里把整条路走一遍：登录、找到电脑、经内置 Tailscale 打开网页、退到后台再回来、杀掉重开。
# 对面是 ../ios/tailnet/node_test.go 里的模拟网络，不碰真的 Tailscale。截图和结果在 build/check/。
# 模拟器要有硬件加速：没有的话系统网页组件打开任何网页都会崩溃，只能走到连上电脑那一步。
# 机器慢时用 KOMO_CHECK_SLOW=3 把等待时间放长到 3 倍。
set -euo pipefail
cd "$(dirname "$0")/.."

out="$PWD/build/check"
mkdir -p "$out"
for old in control-url ca.pem auth-url report.json stop; do [ ! -e "$out/$old" ] || mv -f "$out/$old" "$out/$old.old"; done
app="dev.komo.android"
slow="${KOMO_CHECK_SLOW:-1}"
adb="${ANDROID_HOME:+$ANDROID_HOME/platform-tools/}adb"

[ -n "${KOMO_CHECK_APK:-}" ] || ./gradlew -q assembleDebug
apk="${KOMO_CHECK_APK:-app/build/outputs/apk/debug/app-debug.apk}"

(cd ../ios/tailnet && KOMO_SIMNET="$out" KOMO_SIMNET_LOGIN_DELAY=8s go test -count=1 -timeout 60m -run TestHoldSimnet . >"$out/simnet.log" 2>&1) &
trap 'touch "$out/stop"; wait || true' EXIT

in_app() { "$adb" shell run-as "$app" "$@"; }
shot() { "$adb" exec-out screencap -p >"$out/$1.png"; }
# 登录地址写在 App 自己的目录里，拿过来放进模拟网络等着的地方。
wait_for() {
  for _ in $(seq $(($2 * slow))); do
    if [ "$1" = auth-url ]; then
      in_app cat files/auth-url 2>/dev/null >"$out/auth-url.new" || true
      if grep -q /auth/ "$out/auth-url.new"; then return; fi
    elif [ -s "$out/$1" ]; then
      return
    fi
    sleep 1
  done
  echo "等不到 $1" >&2
  shot 失败时
  "$adb" logcat -d -t 400 >"$out/logcat.txt"
  exit 1
}
# 模拟器慢的时候会弹“没有响应”，挡住截图。
"$adb" shell settings put global hide_error_dialogs 1
launch() { "$adb" shell am start -W -n "$app/.MainActivity" >/dev/null; }
again() { mv -f "$out/report.json" "$out/report-$1.json"; }

wait_for control-url 300
"$adb" install -r "$apk" >/dev/null
"$adb" shell pm clear "$app" >/dev/null
# 模拟网络只听本机回环，把它的端口搬进模拟器。
port="$(sed 's/.*://' "$out/control-url")"
pid="$(lsof -nP -t -iTCP:"$port" -sTCP:LISTEN | head -1)"
for port in $(lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n127\.0\.0\.1://p' | sort -u); do
  "$adb" reverse "tcp:$port" "tcp:$port" >/dev/null
done
in_app mkdir -p files
for file in control-url ca.pem; do in_app sh -c "'cat > files/$file'" <"$out/$file"; done

launch
wait_for auth-url 60
sleep $((2 * slow))
shot 1-登录
cp "$out/auth-url.new" "$out/auth-url"
wait_for report.json 120
shot 2-网页
again first

"$adb" shell input keyevent HOME
sleep 15
[ ! -e "$out/report.json" ] || mv -f "$out/report.json" "$out/report-background.json"
launch
wait_for report.json 60
shot 3-从后台回来
again resumed

# 杀掉再开：不用再登录，直接到网页。
"$adb" shell am force-stop "$app"
in_app truncate -s 0 files/auth-url
sleep 1
[ ! -e "$out/report.json" ] || mv -f "$out/report.json" "$out/report-background.json"
launch
wait_for report.json 60
again reopened
if [ -n "$(in_app cat files/auth-url)" ]; then echo "重开后又要登录" >&2; exit 1; fi

for name in first resumed reopened; do
  echo "$name：$(cat "$out/report-$name.json")"
  jq -e '.host == "mac-komo.komo-test.ts.net" and .origin == "https://mac-komo.komo-test.ts.net"
    and .page.secure and .page.events >= 3 and .page.stored' "$out/report-$name.json" >/dev/null
done
# 重开用的是存下的首页，没有等连上网再去取。
jq -e '.page.from == "saved"' "$out/report-reopened.json" >/dev/null || { echo "重开后没有用存下的首页" >&2; exit 1; }
echo "都通过了"
