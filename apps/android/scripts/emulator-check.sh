#!/usr/bin/env bash
# 在已经开着的安卓模拟器里把整条路走一遍：打开网页、退到后台再回来、杀掉重开。
# 对面是 ../ios/tailnet/proxy_test.go 里的假 Komo。登录要在浏览器里点，这里不走。截图和结果在 build/check/。
# 模拟器要有硬件加速：没有的话系统网页组件打开任何网页都会崩溃。
# 机器慢时用 KOMO_CHECK_SLOW=3 把等待时间放长到 3 倍。
set -euo pipefail
cd "$(dirname "$0")/.."

out="$PWD/build/check"
mkdir -p "$out"
for old in url ca.pem report.json stop; do [ ! -e "$out/$old" ] || mv -f "$out/$old" "$out/$old.old"; done
app="dev.komo.android"
slow="${KOMO_CHECK_SLOW:-1}"
adb="${ANDROID_HOME:+$ANDROID_HOME/platform-tools/}adb"

[ -n "${KOMO_CHECK_APK:-}" ] || ./gradlew -q assembleDebug
apk="${KOMO_CHECK_APK:-app/build/outputs/apk/debug/app-debug.apk}"

(cd ../ios/tailnet && KOMO_CHECK="$out" go test -count=1 -timeout 60m -run TestHoldKomo . >"$out/komo.log" 2>&1) &
trap 'touch "$out/stop"; wait || true' EXIT

in_app() { "$adb" shell run-as "$app" "$@"; }
shot() { "$adb" exec-out screencap -p >"$out/$1.png"; }
wait_for() {
  for _ in $(seq $(($2 * slow))); do
    [ -s "$out/$1" ] && return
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

wait_for url 300
port="$(sed 's/.*:\([0-9]*\).*/\1/' "$out/url")"
host="localhost:$port"
"$adb" install -r "$apk" >/dev/null
"$adb" shell pm clear "$app" >/dev/null
# 假 Komo 只听本机回环，把它的端口搬进模拟器。
"$adb" reverse "tcp:$port" "tcp:$port" >/dev/null
in_app mkdir -p files shared_prefs
in_app sh -c "'cat > files/ca.pem'" <"$out/ca.pem"
in_app sh -c "'cat > shared_prefs/komo.xml'" <<<"<map><string name=\"account\">https://$host/</string></map>"

launch
wait_for report.json 60
shot 1-网页
again first

"$adb" shell input keyevent HOME
sleep 15
[ ! -e "$out/report.json" ] || mv -f "$out/report.json" "$out/report-background.json"
launch
wait_for report.json 60
shot 2-从后台回来
again resumed

"$adb" shell am force-stop "$app"
sleep 1
[ ! -e "$out/report.json" ] || mv -f "$out/report.json" "$out/report-background.json"
launch
wait_for report.json 60
again reopened

for name in first resumed reopened; do
  echo "$name：$(cat "$out/report-$name.json")"
  jq -e --arg host "$host" '.host == $host and .origin == "https://" + $host
    and .page.secure and .page.events >= 3 and .page.stored' "$out/report-$name.json" >/dev/null
done
# 重开用的是存下的首页，没有等连上网再去取。
jq -e '.page.from == "saved"' "$out/report-reopened.json" >/dev/null || { echo "重开后没有用存下的首页" >&2; exit 1; }
echo "都通过了"
