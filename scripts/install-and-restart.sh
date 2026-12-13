#!/usr/bin/env bash
# 从本地源码装 komo 并重启 systemd 管的 Gateway，起不来就自动回滚。一条命令做完：
#
#   scripts/install-and-restart.sh [--label 标签] [--check '<字符串>'] [--no-web]
#                                  [--unit komo-gateway] [--url http://127.0.0.1:7777/] [--prefix DIR]
#   scripts/install-and-restart.sh --verify   <备份目录>   # 重启后再核对一遍
#   scripts/install-and-restart.sh --rollback <备份目录>   # 换回备份并重启
#
# 流程：
#   1. 备份当前的 <prefix>/komo、web 链接的目标和它指向的网页目录到 ~/komo-backup-<时间>-<标签>/
#      （install-local.sh 会删掉被换下的那一代网页，所以网页目录整份拷走）。本脚本也拷一份进去，
#      源码检出删掉之后 --verify / --rollback 照样能用。
#   2. 删掉 target/.install-local-root，让 install-local.sh 重编本检出的 workspace crate，
#      再 install-local.sh --no-restart 编译、装二进制和网页。给了 --check 就用 grep -a 核对新二进制
#      里有这段文字，没有就把备份换回去、不重启。
#   3. 换二进制和重启在同一个流程里（codemode 协议号可能变，新二进制配旧 Gateway 会出错）：
#      sudo -n systemd-run --collect 起一个临时单元，等几秒后 systemctl restart，轮询网页到 200 写
#      RESTART_OK；不到 200 就拷回备份的二进制和网页再 restart，写 ROLLED_BACK。临时单元不在
#      Gateway 的 cgroup 里，Gateway 停下时它不会被一起带走。
#   4. 在 komo 的 bash 里跑（有 KOMO_RUN）时，这条命令就在要被重启的 Gateway 里，打印核对命令后
#      立刻返回，让结果先落进会话；重启后跑打印出来的 --verify。在别处跑时前台轮询 restart.log，
#      出结果后直接核对：is-active、网页 200、cmp 二进制、journalctl 近几分钟没有 panic / ERROR，
#      最后打印一行结论和回滚命令。
#
# 只管系统级 systemd 单元（需要免密 sudo）。用户级单元（systemctl --user）照旧交给
# install-local.sh 自己重启（备份照做，不自动回滚）；没有 systemd 单元时报错退出。
set -euo pipefail

prefix="${KOMO_PREFIX:-${HOME}/.local/bin}"
unit="komo-gateway"
url="http://127.0.0.1:7777/"
label=""
check=""
web=1
mode="install"
backup=""
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }
while [ $# -gt 0 ]; do
  case "$1" in
    --label) label="$2"; shift 2 ;;
    --check) check="$2"; shift 2 ;;
    --no-web) web=0; shift ;;
    --unit) unit="$2"; shift 2 ;;
    --url) url="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --verify) mode="verify"; backup="${2:?--verify 后面写备份目录}"; shift 2 ;;
    --rollback) mode="rollback"; backup="${2:?--rollback 后面写备份目录}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "不认识的参数：$1（--help 看用法）" >&2; exit 2 ;;
  esac
done

self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"

# ---------------------------------------------------------------- 服务在哪
scope=""
if command -v systemctl >/dev/null 2>&1; then
  if systemctl cat "${unit}" >/dev/null 2>&1; then
    scope="system"
  elif systemctl --user cat "${unit}" >/dev/null 2>&1; then
    scope="user"
  fi
fi

die() { echo "$*" >&2; exit 1; }

need_system_sudo() {
  sudo -n true 2>/dev/null || die "重启系统级单元 ${unit} 要免密 sudo（sudo -n 失败）。配好 sudoers 后再跑，或手动：scripts/install-local.sh --no-restart && sudo systemctl restart ${unit}"
}

journal() {
  if [ "${scope}" = system ]; then
    sudo -n journalctl -u "${unit}" "$@" --no-pager 2>/dev/null || journalctl -u "${unit}" "$@" --no-pager 2>/dev/null
  else
    journalctl --user -u "${unit}" "$@" --no-pager 2>/dev/null
  fi
}

http_code() { curl -s -o /dev/null -w '%{http_code}' --max-time 3 "${url}" 2>/dev/null || true; }

# ---------------------------------------------------------------- 临时单元里跑的那段
# 由 root 跑（systemd-run 的临时单元），参数走环境变量。拷回的文件把属主改回用户。
write_restart_script() {
  cat > "$1" <<'RESTART'
#!/bin/bash
set -u
exec >>"${KB_LOG}" 2>&1
poll() {
  local code=""
  for _ in $(seq 1 "${KB_POLL:-60}"); do
    code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "${KB_URL}" 2>/dev/null || true)"
    [ "${code}" = 200 ] && return 0
    sleep 1
  done
  echo "$(date -Is) ${KB_POLL:-60} 秒内网页没到 200（最后一次 ${code:-无响应}）"
  return 1
}
restore() {
  if [ -f "${KB_DIR}/komo" ]; then
    cp -p "${KB_DIR}/komo" "${KB_PREFIX}/komo.rollback" && mv -f "${KB_PREFIX}/komo.rollback" "${KB_PREFIX}/komo"
    echo "$(date -Is) 已拷回备份的二进制"
  else
    echo "$(date -Is) 备份里没有二进制，换不回去"
  fi
  if [ -s "${KB_DIR}/web-link" ]; then
    local link gen
    link="$(cat "${KB_DIR}/web-link")"
    gen="$(basename "${link}")"
    if [ -d "${KB_DIR}/web/${gen}" ] && [ ! -e "${KB_PREFIX}/${link}" ]; then
      mkdir -p "$(dirname "${KB_PREFIX}/${link}")"
      cp -R "${KB_DIR}/web/${gen}" "${KB_PREFIX}/${link}"
      chown -R "${KB_OWNER}" "${KB_PREFIX}/${link}"
    fi
    ln -sfn "${link}" "${KB_PREFIX}/web.rollback" && mv -fT "${KB_PREFIX}/web.rollback" "${KB_PREFIX}/web"
    chown -h "${KB_OWNER}" "${KB_PREFIX}/web"
    echo "$(date -Is) web 链接已指回 ${link}"
  fi
}
if [ "${KB_MODE}" = rollback ]; then
  echo "$(date -Is) 按要求回滚到 ${KB_DIR}"
  restore
  systemctl restart "${KB_UNIT}"
  if poll; then echo "ROLLBACK_OK $(date -Is)"; else echo "ROLLBACK_FAILED $(date -Is)"; fi
  exit 0
fi
echo "$(date -Is) ${KB_DELAY} 秒后重启 ${KB_UNIT}"
sleep "${KB_DELAY}"
echo "$(date -Is) systemctl restart ${KB_UNIT}"
systemctl restart "${KB_UNIT}"
if poll; then
  echo "RESTART_OK $(date -Is)"
  exit 0
fi
echo "$(date -Is) 新版本没起来，回滚"
journalctl -u "${KB_UNIT}" -n 30 --no-pager || true
restore
systemctl restart "${KB_UNIT}"
if poll; then echo "ROLLED_BACK $(date -Is)（旧版本已起来）"; else echo "ROLLED_BACK $(date -Is)（回滚后网页仍不是 200，要人看）"; fi
RESTART
  chmod +x "$1"
}

# 起临时单元：what=restart|rollback，delay 秒后动手。
launch() {
  local what="$1" delay="$2"
  : > "${backup}/restart.log"
  write_restart_script "${backup}/restart.sh"
  sudo -n systemd-run --collect --quiet \
    --unit "komo-restart-$(date +%Y%m%d%H%M%S)" \
    --description "komo 装机后重启 ${unit}" \
    --setenv=KB_MODE="${what}" --setenv=KB_DELAY="${delay}" --setenv=KB_UNIT="${unit}" \
    --setenv=KB_URL="${url}" --setenv=KB_DIR="${backup}" --setenv=KB_PREFIX="${prefix}" \
    --setenv=KB_LOG="${backup}/restart.log" --setenv=KB_OWNER="$(id -un):$(id -gn)" \
    /bin/bash "${backup}/restart.sh"
}

# 前台短轮询 restart.log，等到 RESTART_OK / ROLLED_BACK / ROLLBACK_*（最多约 3 分钟）。
wait_for_log() {
  for _ in $(seq 1 90); do
    if grep -qE '^(RESTART_OK|ROLLED_BACK|ROLLBACK_OK|ROLLBACK_FAILED)' "${backup}/restart.log" 2>/dev/null; then
      return 0
    fi
    sleep 2
  done
  return 1
}

# ---------------------------------------------------------------- 核对
verify() {
  [ -d "${backup}" ] || die "没有这个备份目录：${backup}"
  # shellcheck disable=SC1091
  [ -f "${backup}/info" ] && . "${backup}/info"
  local problems=() line since
  line="$(grep -E '^(RESTART_OK|ROLLED_BACK|ROLLBACK_OK|ROLLBACK_FAILED)' "${backup}/restart.log" 2>/dev/null | tail -1 || true)"
  echo "restart.log：${line:-（还没有结果）}"
  case "${line}" in RESTART_OK*|ROLLBACK_OK*) ;; *) problems+=("restart.log 不是 RESTART_OK") ;; esac
  local active
  if [ "${scope}" = user ]; then active="$(systemctl --user is-active "${unit}" 2>/dev/null || true)"
  else active="$(systemctl is-active "${unit}" 2>/dev/null || true)"; fi
  echo "is-active：${active}"
  [ "${active}" = active ] || problems+=("${unit} 不是 active")
  local code; code="$(http_code)"
  echo "网页 ${url}：${code:-无响应}"
  [ "${code}" = 200 ] || problems+=("网页不是 200")
  if [ "${line%% *}" != ROLLBACK_OK ] && [ -n "${KB_BUILT:-}" ] && [ -f "${KB_BUILT}" ]; then
    if cmp -s "${prefix}/komo" "${KB_BUILT}"; then echo "cmp：${prefix}/komo 与 ${KB_BUILT} 相同"
    else echo "cmp：不同"; problems+=("装上的二进制与编出来的不同"); fi
  fi
  if [ -n "${KB_CHECK:-}" ]; then
    if grep -a -q -- "${KB_CHECK}" "${prefix}/komo"; then echo "check：二进制里有「${KB_CHECK}」"
    else echo "check：二进制里没有「${KB_CHECK}」"; problems+=("--check 的文字不在二进制里"); fi
  fi
  since="${KB_STARTED:-5 min ago}"
  local bad
  bad="$(journal --since "${since}" | grep -E 'panic|ERROR' || true)"
  if [ -n "${bad}" ]; then
    echo "journalctl（${since} 起）有 panic / ERROR："; echo "${bad}" | tail -5
    problems+=("日志里有 panic / ERROR")
  else
    echo "journalctl（${since} 起）：没有 panic / ERROR"
  fi
  if [ ${#problems[@]} -eq 0 ]; then
    echo "结论：OK —— $("${prefix}/komo" --version 2>/dev/null || echo komo) 在跑。"
  else
    local joined
    joined="$(printf '%s；' "${problems[@]}")"
    echo "结论：有问题 —— ${joined%；}"
  fi
  echo "回滚：bash ${backup}/install-and-restart.sh --rollback ${backup}"
  [ ${#problems[@]} -eq 0 ]
}

# ---------------------------------------------------------------- 入口
if [ "${mode}" = verify ]; then
  [ -n "${scope}" ] || die "找不到 systemd 单元 ${unit}"
  verify
  exit $?
fi

if [ "${mode}" = rollback ]; then
  [ -d "${backup}" ] || die "没有这个备份目录：${backup}"
  [ "${scope}" = system ] || die "--rollback 只管系统级单元；用户级的手动：cp -p ${backup}/komo ${prefix}/komo && systemctl --user restart ${unit}"
  need_system_sudo
  # 回滚时 restart.log 重写，装机那次的结果留在 restart.install.log。
  [ -f "${backup}/restart.log" ] && mv -f "${backup}/restart.log" "${backup}/restart.install.log"
  launch rollback 2
  if [ -n "${KOMO_RUN:-}" ]; then
    echo "已起临时单元，约 2 秒后回滚并重启 ${unit}（本命令所在的 Gateway 也会重启）。结果看 ${backup}/restart.log"
    exit 0
  fi
  wait_for_log || die "3 分钟内 restart.log 没出结果：${backup}/restart.log"
  tail -3 "${backup}/restart.log"
  grep -q '^ROLLBACK_OK' "${backup}/restart.log"
  exit $?
fi

[ -n "${scope}" ] || die "找不到 systemd 单元 ${unit}（系统级和用户级都没有）。这个脚本只管 systemd 装的 Gateway；其它情况用 scripts/install-local.sh。"
command -v curl >/dev/null 2>&1 || die "要 curl 轮询网页，装上再跑"
[ "${scope}" = system ] && need_system_sudo

root="$(cd "$(dirname "$0")/.." && pwd)"
[ -n "${label}" ] || label="$(git -C "${root}" rev-parse --short HEAD 2>/dev/null || echo local)"
label="$(printf '%s' "${label}" | tr -c 'A-Za-z0-9._-' '-')"
backup="${HOME}/komo-backup-$(date +%Y%m%d-%H%M%S)-${label}"
mkdir -p "${backup}"

echo "==> 备份到 ${backup}"
if [ -f "${prefix}/komo" ]; then
  cp -p "${prefix}/komo" "${backup}/komo"
else
  echo "    ${prefix}/komo 不存在：新版本起不来时没有二进制可换回" >&2
fi
if [ -L "${prefix}/web" ]; then
  link="$(readlink "${prefix}/web")"
  printf '%s\n' "${link}" > "${backup}/web-link"
  if [ -d "${prefix}/${link}" ]; then
    mkdir -p "${backup}/web"
    cp -R "${prefix}/${link}" "${backup}/web/$(basename "${link}")"
  fi
fi
cp -p "${self}" "${backup}/install-and-restart.sh"

if [ -z "${CARGO_TARGET_DIR:-}" ]; then
  common="$(git -C "${root}" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)"
  if [ -n "${common}" ]; then target_dir="$(dirname "${common}")/target"; else target_dir="${root}/target"; fi
else
  target_dir="${CARGO_TARGET_DIR}"
fi
rm -f "${target_dir}/.install-local-root"

args=(--no-restart --prefix "${prefix}")
[ "${web}" = 1 ] || args+=(--no-web)
if [ "${scope}" = user ]; then
  # 用户级单元：install-local.sh 原来的行为（komo gateway restart，在 komo 里跑时推迟到命令结束后）。
  echo "==> 用户级单元 ${unit}：交给 install-local.sh 装并重启（不自动回滚）"
  user_args=(--prefix "${prefix}")
  [ "${web}" = 1 ] || user_args+=(--no-web)
  "${root}/scripts/install-local.sh" "${user_args[@]}"
  echo "回滚：cp -p ${backup}/komo ${prefix}/komo && systemctl --user restart ${unit}"
  exit 0
fi

echo "==> scripts/install-local.sh ${args[*]}"
"${root}/scripts/install-local.sh" "${args[@]}"

restore_now() {
  if [ -f "${backup}/komo" ]; then
    cp -p "${backup}/komo" "${prefix}/komo.rollback" && mv -f "${prefix}/komo.rollback" "${prefix}/komo"
  fi
  if [ -s "${backup}/web-link" ]; then
    local link; link="$(cat "${backup}/web-link")"
    [ -e "${prefix}/${link}" ] || cp -R "${backup}/web/$(basename "${link}")" "${prefix}/${link}"
    ln -sfn "${link}" "${prefix}/web.rollback" && mv -fT "${prefix}/web.rollback" "${prefix}/web"
  fi
}
if [ -n "${check}" ] && ! grep -a -q -- "${check}" "${prefix}/komo"; then
  restore_now
  die "新二进制里没有「${check}」，已换回备份，没有重启。"
fi

{
  printf 'KB_BUILT=%q\n' "${target_dir}/release/komo"
  printf 'KB_CHECK=%q\n' "${check}"
  printf 'KB_STARTED=%q\n' "$(date '+%Y-%m-%d %H:%M:%S')"
  printf 'KB_COMMIT=%q\n' "$(git -C "${root}" log -1 --format='%h %s' 2>/dev/null | cut -c1-72)"
} > "${backup}/info"

if [ -n "${KOMO_RUN:-}" ]; then
  launch restart 5
  echo "==> 已起临时单元：约 5 秒后重启 ${unit}，网页不到 200 就自动回滚。本命令所在的 Gateway 也会重启。"
  echo "重启后核对：bash ${backup}/install-and-restart.sh --verify ${backup}"
  echo "回滚：bash ${backup}/install-and-restart.sh --rollback ${backup}"
  exit 0
fi

launch restart 2
echo "==> 已起临时单元：约 2 秒后重启 ${unit}，轮询 ${backup}/restart.log"
wait_for_log || die "3 分钟内 restart.log 没出结果：${backup}/restart.log"
verify
