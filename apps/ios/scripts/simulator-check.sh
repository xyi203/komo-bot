#!/usr/bin/env bash
# 在 iPhone 模拟器里把整条路走一遍：打开网页、退到后台再回来、杀掉重开。
# 对面是 tailnet/proxy_test.go 里的假 Komo。登录要在系统弹窗上点，这里不走。截图和结果在 build/check/。
#
#   scripts/simulator-check.sh [模拟器名字]
set -euo pipefail
cd "$(dirname "$0")/.."

out="$PWD/build/check"
rm -rf "$out"
mkdir -p "$out"
app="dev.komo.ios"

xcodebuild build -project Komo.xcodeproj -scheme Komo -configuration Debug \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath build/derived CODE_SIGNING_ALLOWED=NO -quiet

device="$(xcrun simctl list devices available -j | jq -r --arg name "${1:-}" \
  '[.devices | to_entries[] | select(.key | contains("iOS")) | .value[] | select(.name | startswith("iPhone")) | select($name == "" or .name == $name)] | last | .udid')"
xcrun simctl bootstatus "$device" -b

(cd tailnet && KOMO_CHECK="$out" go test -count=1 -timeout 20m -run TestHoldKomo . >"$out/komo.log" 2>&1) &
trap 'touch "$out/stop"; wait || true; xcrun simctl shutdown "$device" || true' EXIT

wait_for() {
  for _ in $(seq "$2"); do
    [ -s "$out/$1" ] && return
    sleep 1
  done
  echo "等不到 $1" >&2
  xcrun simctl io "$device" screenshot "$out/失败时.png"
  exit 1
}

wait_for url 300
url="$(cat "$out/url")"
xcrun simctl keychain "$device" add-root-cert "$out/ca.pem"
# 上次留下的首页会让第一次打开也走存下的。
xcrun simctl uninstall "$device" "$app"
xcrun simctl install "$device" build/derived/Build/Products/Debug-iphonesimulator/Komo.app
# 从命令行盖掉 App 存的地址。
launch() { xcrun simctl launch "$@" "$device" "$app" -AppleLanguages "(zh-Hans)" -komo.account "$url"; }
launch
wait_for report.json 60
sleep 2
xcrun simctl io "$device" screenshot "$out/1-网页.png"
cp "$out/report.json" "$out/report-first.json"

xcrun simctl launch "$device" com.apple.Preferences
sleep 15
rm -f "$out/report.json"
launch
wait_for report.json 60
xcrun simctl io "$device" screenshot "$out/2-从后台回来.png"
cp "$out/report.json" "$out/report-resumed.json"

rm -f "$out/report.json"
launch --terminate-running-process
wait_for report.json 60

host="${url#https://}"
host="${host%/}"
for report in "$out"/report-first.json "$out"/report-resumed.json "$out"/report.json; do
  echo "$(basename "$report")：$(cat "$report")"
  jq -e --arg host "$host" '.host == $host and .origin == "https://" + $host
    and .page.secure and .page.events >= 3 and .page.stored' "$report" >/dev/null
done
# 重开用的是存下的首页，没有等连上网再去取。
jq -e '.page.from == "saved"' "$out/report.json" >/dev/null || { echo "重开后没有用存下的首页" >&2; exit 1; }
echo "都通过了"
