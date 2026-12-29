#!/usr/bin/env bash
# 从本地源码装 komo 并重启 systemd 管的 Gateway，起不来就自动回滚。一条命令做完：
#
#   scripts/install-and-restart.sh [--label 标签] [--check '<字符串>'] [--no-web] [--queue] [--no-wait]
#                                  [--unit komo-gateway] [--url http://127.0.0.1:7777/] [--prefix DIR]
#   scripts/install-and-restart.sh --wait     [备份目录]   # 等重启与核对的结果（不给目录 = 最近一份）
#   scripts/install-and-restart.sh --verify   [备份目录]   # 现在再核对一遍（不给目录 = 最近一份）
#   scripts/install-and-restart.sh --rollback <备份目录>   # 换回备份并重启
#
# 流程：
#   1. 拿安装锁（${XDG_STATE_HOME:-~/.local/state}/komo/install.lock，见下）。拿不到：默认报错退出，说明是哪一次安装
#      占着、怎么等它；给了 --queue 就排队，等前一个连重启带核对都做完再接着装（最多 30 分钟，
#      KOMO_INSTALL_QUEUE_SECS 可改）。两次安装不会半途互相重启。
#   2. 备份当前的 <prefix>/komo、web 链接的目标和它指向的网页目录到 ~/komo-backup-<时间>-<标签>/
#      （install-local.sh 会删掉被换下的那一代网页，所以网页目录整份拷走）。本脚本也拷一份进去，
#      源码检出删掉之后 --wait / --verify / --rollback 照样能用。
#   3. 删掉 target/.install-local-root，让 install-local.sh 重编本检出的 workspace crate，
#      再 install-local.sh --no-restart 编译、装二进制和网页。给了 --check 就用 grep -a 核对新二进制
#      里有这段文字，没有就把备份换回去、不重启。
#   4. 重启和核对整段交给后台：sudo -n systemd-run --collect 起一个临时单元（以当前用户身份跑备份里那份
#      脚本的 --finish），等几秒后 systemctl restart，轮询网页到 200；不到 200 就拷回备份的二进制和网页
#      再 restart。然后核对：is-active、网页 200、cmp 二进制、--check、journalctl 近几分钟没有 panic / ERROR。
#      过程写 <备份>/restart.log，结论写 <备份>/result（第一行 RESULT=OK | PROBLEM | ROLLED_BACK |
#      ROLLBACK_OK | ROLLBACK_FAILED，后面是核对明细），写完才放锁。
#      为什么不用 setsid：Gateway 单元是 KillMode=control-group，重启时整个 cgroup 一起杀，setsid
#      脱离了进程组也逃不掉；临时单元是另一个 cgroup，Gateway 停下时不会被带走。所以在 worker 里装、
#      多个 worker 同时装，重启都不会打断这一段。
#   5. 调用方等结果：不在 komo 里跑（没有 KOMO_RUN）时前台直接等 result 并打印（--no-wait 不等）。
#      在 komo 的 bash 里跑时，这条命令就在要被重启的 Gateway 里，打印等结果的命令后立刻返回（约 5 秒后
#      才重启，结果先落进会话）；重启后跑打印出来的 --wait（没出结果会等，最多 5 分钟，KOMO_INSTALL_WAIT_SECS
#      可改），或者建一个带 precheck 的 `komo automation create --once` 等 result 出来。
#
# 安装锁：flock 只护住「看谁占着、写上自己」这一小段；占用记在 install.owner（pid、临时单元名、备份目录）。
# 前台阶段由本进程占着，交给临时单元时把单元名一起写上，单元跑完删掉 owner。pid 不在、单元也不在跑的
# owner 算失效（比如前一个安装被 kill -9），下一个安装会说一声后接手。--rollback 同样要拿锁。
#
# 只管系统级 systemd 单元（需要免密 sudo）。用户级单元（systemctl --user）照旧交给
# install-local.sh 自己重启（拿锁、备份照做，不自动回滚）；没有 systemd 单元时报错退出。
set -euo pipefail

prefix="${KOMO_PREFIX:-${HOME}/.local/bin}"
unit="komo-gateway"
url="http://127.0.0.1:7777/"
label=""
check=""
web=1
mode="install"
backup=""
queue=0
nowait=0
finish_what=""
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }
# 可省略的目录参数：下一个词不是选项才算。
optional_dir() { case "${1:-}" in ""|-*) echo "" ;; *) echo "$1" ;; esac; }
while [ $# -gt 0 ]; do
  case "$1" in
    --label) label="$2"; shift 2 ;;
    --check) check="$2"; shift 2 ;;
    --no-web) web=0; shift ;;
    --unit) unit="$2"; shift 2 ;;
    --url) url="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --queue) queue=1; shift ;;
    --no-wait) nowait=1; shift ;;
    --verify|--wait)
      mode="${1#--}"; backup="$(optional_dir "${2:-}")"
      if [ -n "${backup}" ]; then shift 2; else shift; fi ;;
    --rollback) mode="rollback"; backup="${2:?--rollback 后面写备份目录}"; shift 2 ;;
    --finish) mode="finish"; backup="$2"; finish_what="$3"; shift 3 ;;  # 内部：临时单元里跑
    -h|--help) usage; exit 0 ;;
    *) echo "不认识的参数：$1（--help 看用法）" >&2; exit 2 ;;
  esac
done

self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
die() { echo "$*" >&2; exit 1; }

# ---------------------------------------------------------------- 服务在哪
scope=""
if command -v systemctl >/dev/null 2>&1; then
  if systemctl cat "${unit}" >/dev/null 2>&1; then
    scope="system"
  elif systemctl --user cat "${unit}" >/dev/null 2>&1; then
    scope="user"
  fi
fi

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
# Gateway 自己报的构建信息（/healthz）：核对「在跑的是不是新进程」要看它，不是磁盘上的二进制。
health_json() { curl -s --max-time 3 "${url%/}/healthz" 2>/dev/null || true; }
health_field() { printf '%s' "$1" | sed -n "s/.*\"$2\":\"\([^\"]*\)\".*/\1/p"; }

latest_backup() {
  local found
  found="$(find "${HOME}" -maxdepth 1 -type d -name 'komo-backup-*' 2>/dev/null | sort | tail -1)"
  [ -n "${found}" ] || die "${HOME} 下没有 komo-backup-* 备份目录"
  echo "${found}"
}

# ---------------------------------------------------------------- 安装锁
lock_dir="${KOMO_INSTALL_LOCK_DIR:-${XDG_STATE_HOME:-${HOME}/.local/state}/komo}"
lock_file="${lock_dir}/install.lock"
owner_file="${lock_dir}/install.owner"
owned=0      # 本进程写的 owner
handed=0     # 已交给临时单元，退出时不删

# owner 还活着：pid 在且是本脚本，或临时单元还在跑。
owner_alive() {
  [ -f "${owner_file}" ] || return 1
  local KO_PID="" KO_UNIT=""
  # shellcheck disable=SC1090
  . "${owner_file}" 2>/dev/null || return 1
  if [ -n "${KO_PID}" ] && kill -0 "${KO_PID}" 2>/dev/null \
    && tr '\0' ' ' < "/proc/${KO_PID}/cmdline" 2>/dev/null | grep -q 'install-and-restart'; then
    return 0
  fi
  if [ -n "${KO_UNIT}" ]; then
    case "$(systemctl is-active "${KO_UNIT}" 2>/dev/null || true)" in active|activating|reloading) return 0 ;; esac
  fi
  return 1
}

owner_line() {
  local KO_LABEL="" KO_BACKUP="" KO_STARTED="" KO_PID="" KO_UNIT=""
  # shellcheck disable=SC1090
  . "${owner_file}" 2>/dev/null || true
  echo "「${KO_LABEL:-?}」（${KO_STARTED:-?} 开始，pid ${KO_PID:-—}${KO_UNIT:+，临时单元 ${KO_UNIT}}，备份 ${KO_BACKUP:-?}）"
}

write_owner() {  # pid unit
  {
    printf 'KO_PID=%q\n' "$1"
    printf 'KO_UNIT=%q\n' "$2"
    printf 'KO_LABEL=%q\n' "${label:-$mode}"
    printf 'KO_BACKUP=%q\n' "${backup}"
    printf 'KO_STARTED=%q\n' "${lock_started}"
  } > "${owner_file}.tmp"
  mv -f "${owner_file}.tmp" "${owner_file}"
}

lock_started=""
acquire_lock() {
  mkdir -p "${lock_dir}"
  lock_started="$(date '+%Y-%m-%d %H:%M:%S')"
  local deadline=$(( $(date +%s) + ${KOMO_INSTALL_QUEUE_SECS:-1800} )) said=0
  while :; do
    exec 9>"${lock_file}"
    flock -w 30 9 || die "30 秒拿不到 ${lock_file} 的 flock（有进程卡在临界区？）"
    if owner_alive; then
      local who; who="$(owner_line)"
      exec 9>&-
      if [ "${queue}" = 0 ]; then
        local KO_BACKUP=""
        # shellcheck disable=SC1090
        . "${owner_file}" 2>/dev/null || true
        echo "另一次安装还没做完：${who}" >&2
        [ -n "${KO_BACKUP}" ] && echo "等它：bash ${KO_BACKUP}/install-and-restart.sh --wait ${KO_BACKUP}" >&2
        die "这次没有动任何东西。等它做完再装，或者加 --queue 排队。"
      fi
      [ "${said}" = 1 ] || echo "==> 另一次安装还没做完：${who}，排队等（最多 ${KOMO_INSTALL_QUEUE_SECS:-1800} 秒）"
      said=1
      [ "$(date +%s)" -lt "${deadline}" ] || die "排队超时：${who} 还没做完"
      sleep 5
      continue
    fi
    if [ -f "${owner_file}" ]; then
      echo "==> 上一次安装 $(owner_line) 已经不在跑了，接手安装锁" >&2
    fi
    write_owner "$$" ""
    owned=1
    exec 9>&-
    return 0
  done
}

release_lock() {
  [ "${owned}" = 1 ] && [ "${handed}" = 0 ] || return 0
  local KO_PID=""
  # shellcheck disable=SC1090
  . "${owner_file}" 2>/dev/null || return 0
  [ "${KO_PID}" = "$$" ] && rm -f "${owner_file}"
  return 0
}
trap release_lock EXIT

# ---------------------------------------------------------------- 换回备份（前台与临时单元共用）
restore_backup() {
  if [ -f "${backup}/komo" ]; then
    cp -p "${backup}/komo" "${prefix}/komo.rollback" && mv -f "${prefix}/komo.rollback" "${prefix}/komo"
    echo "$(date -Is) 已拷回备份的二进制"
  else
    echo "$(date -Is) 备份里没有二进制，换不回去"
  fi
  if [ -s "${backup}/web-link" ]; then
    local link gen
    link="$(cat "${backup}/web-link")"
    gen="$(basename "${link}")"
    if [ -d "${backup}/web/${gen}" ] && [ ! -e "${prefix}/${link}" ]; then
      mkdir -p "$(dirname "${prefix}/${link}")"
      cp -R "${backup}/web/${gen}" "${prefix}/${link}"
    fi
    ln -sfn "${link}" "${prefix}/web.rollback" && mv -fT "${prefix}/web.rollback" "${prefix}/web"
    echo "$(date -Is) web 链接已指回 ${link}"
  fi
}

# 不认 env.sealed 的旧版本只读明文 .env：换回去之前，用现在这份二进制把密钥写回去（docs/vault.md §2）。
# 先停服务，不然在跑的新版本一秒内又会收走。
restore_keys() {
  local home
  home="$(systemctl show -p Environment --value "${unit}" 2>/dev/null | tr ' ' '\n' | sed -n 's/^KOMO_HOME=//p')"
  home="${home:-${HOME}/.komo}"
  { [ -f "${home}/env.sealed" ] && [ -f "${backup}/komo" ]; } || return 0
  if "${backup}/komo" config export-env --help >/dev/null 2>&1; then return 0; fi
  sudo -n systemctl stop "${unit}" || true
  if (umask 077; KOMO_HOME="${home}" "${prefix}/komo" config export-env > "${home}/.env.rollback") \
    && mv -f "${home}/.env.rollback" "${home}/.env"; then
    echo "$(date -Is) 旧版本不认加密存放的密钥，已写回 ${home}/.env"
  else
    rm -f "${home}/.env.rollback"
    echo "$(date -Is) 密钥没能写回 ${home}/.env：旧版本会缺密钥，要人手动填"
  fi
}

# ---------------------------------------------------------------- 核对
verify() {
  [ -d "${backup}" ] || die "没有这个备份目录：${backup}"
  local KB_BUILT="" KB_CHECK="" KB_STARTED=""
  # shellcheck disable=SC1091
  [ -f "${backup}/info" ] && . "${backup}/info"
  local problems=() line since
  line="$(grep -E '^(RESTART_OK|ROLLED_BACK|ROLLBACK_OK|ROLLBACK_FAILED)' "${backup}/restart.log" 2>/dev/null | tail -1 || true)"
  echo "备份：${backup}"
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
  if [ "${line%% *}" != ROLLBACK_OK ] && [ -n "${KB_BUILT}" ] && [ -f "${KB_BUILT}" ]; then
    if cmp -s "${prefix}/komo" "${KB_BUILT}"; then echo "cmp：${prefix}/komo 与 ${KB_BUILT} 相同"
    else echo "cmp：不同"; problems+=("装上的二进制与编出来的不同"); fi
  fi
  if [ -n "${KB_CHECK}" ]; then
    if grep -a -q -- "${KB_CHECK}" "${prefix}/komo"; then echo "check：二进制里有「${KB_CHECK}」"
    else echo "check：二进制里没有「${KB_CHECK}」"; problems+=("--check 的文字不在二进制里"); fi
  fi
  since="${KB_STARTED:-5 min ago}"
  local health running disk started_at restart_at started_epoch
  health="$(health_json)"
  running="$(health_field "${health}" version)"
  disk="$("${prefix}/komo" --version 2>/dev/null | awk '{print $NF}' || true)"
  if [ -z "${running}" ]; then
    echo "Gateway 版本：/healthz 没给出 version"; problems+=("/healthz 读不到 Gateway 版本")
  elif [ -n "${disk}" ] && [ "${running}" != "${disk}" ]; then
    echo "Gateway 版本：在跑 ${running}，磁盘上是 ${disk}"; problems+=("在跑的 Gateway（${running}）不是磁盘上装的版本（${disk}）")
  else
    echo "Gateway 版本：${running}（/healthz）"
  fi
  # 重启失败时旧进程还在答 200：新进程的启动时刻必须晚于我们发出重启的时刻。
  restart_at="$(cat "${backup}/restart-at" 2>/dev/null || true)"
  started_at="$(health_field "${health}" started_at)"
  if [ -n "${restart_at}" ] && [ -n "${started_at}" ]; then
    started_epoch="$(date -d "${started_at}" +%s 2>/dev/null || true)"
    if [ -n "${started_epoch}" ] && [ "${started_epoch}" -lt "${restart_at}" ]; then
      echo "启动时刻：${started_at}，早于这次重启"; problems+=("Gateway 的启动时刻早于这次重启，仍是旧进程")
    fi
  fi
  local bad
  bad="$(journal --since "${since}" | grep -E 'panic|ERROR' || true)"
  if [ -n "${bad}" ]; then
    echo "journalctl（${since} 起）有 panic / ERROR："; echo "${bad}" | tail -5
    problems+=("日志里有 panic / ERROR")
  else
    echo "journalctl（${since} 起）：没有 panic / ERROR"
  fi
  if [ ${#problems[@]} -eq 0 ]; then
    echo "结论：OK —— komo ${running:-?}（Gateway 自己报的版本）在跑。"
  else
    local joined
    joined="$(printf '%s；' "${problems[@]}")"
    echo "结论：有问题 —— ${joined%；}"
  fi
  echo "回滚：bash ${backup}/install-and-restart.sh --rollback ${backup}"
  [ ${#problems[@]} -eq 0 ]
}

# 等 <备份>/result 出来并打印；RESULT=OK / ROLLBACK_OK 退出 0，别的 1，等超时 3。
wait_result() {
  [ -d "${backup}" ] || die "没有这个备份目录：${backup}"
  local secs="${KOMO_INSTALL_WAIT_SECS:-300}" said=0
  local deadline=$(( $(date +%s) + secs ))
  while [ ! -s "${backup}/result" ]; do
    if [ "$(date +%s)" -ge "${deadline}" ]; then
      echo "${secs} 秒内没等到 ${backup}/result。过程看 ${backup}/restart.log：" >&2
      tail -5 "${backup}/restart.log" 2>/dev/null >&2 || true
      exit 3
    fi
    [ "${said}" = 1 ] || echo "==> 等 ${backup}/result（重启与核对在临时单元里跑）"
    said=1
    sleep 2
  done
  cat "${backup}/result"
  grep -qE '^RESULT=(OK|ROLLBACK_OK)$' "${backup}/result"
}

# ---------------------------------------------------------------- 临时单元里跑的那段（--finish）
poll() {
  local code=""
  for _ in $(seq 1 "${KB_POLL:-60}"); do
    code="$(http_code)"
    [ "${code}" = 200 ] && return 0
    sleep 1
  done
  echo "$(date -Is) ${KB_POLL:-60} 秒内网页没到 200（最后一次 ${code:-无响应}）"
  return 1
}

finish() {
  exec >>"${backup}/restart.log" 2>&1
  local outcome restart_ok=1
  if [ "${finish_what}" = rollback ]; then
    echo "$(date -Is) 按要求回滚到 ${backup}"
    restore_keys
    restore_backup
    date +%s > "${backup}/restart-at"
    if sudo -n systemctl restart "${unit}" && poll; then outcome=ROLLBACK_OK; else outcome=ROLLBACK_FAILED; fi
    echo "${outcome} $(date -Is)"
  else
    echo "$(date -Is) ${KB_DELAY:-2} 秒后重启 ${unit}"
    sleep "${KB_DELAY:-2}"
    echo "$(date -Is) systemctl restart ${unit}"
    date +%s > "${backup}/restart-at"
    # 重启命令本身失败：旧进程多半还在答 200，poll 会误判成功，所以失败直接走回滚。
    restart_ok=1
    if ! sudo -n systemctl restart "${unit}"; then
      echo "$(date -Is) systemctl restart 失败"
      restart_ok=0
    fi
    if [ "${restart_ok}" = 1 ] && poll; then
      outcome=RESTART_OK
      echo "RESTART_OK $(date -Is)"
    else
      echo "$(date -Is) 新版本没起来，回滚"
      journal -n 30 || true
      restore_keys
      restore_backup
      date +%s > "${backup}/restart-at"
      sudo -n systemctl restart "${unit}" || echo "$(date -Is) 回滚时 systemctl restart 也失败了"
      outcome=ROLLED_BACK
      if poll; then echo "ROLLED_BACK $(date -Is)（旧版本已起来）"; else echo "ROLLED_BACK $(date -Is)（回滚后网页仍不是 200，要人看）"; fi
    fi
  fi
  local report status
  if report="$(verify 2>&1)"; then status=OK; else status=PROBLEM; fi
  case "${outcome}" in
    ROLLED_BACK|ROLLBACK_FAILED) status="${outcome}" ;;
    ROLLBACK_OK) [ "${status}" = OK ] && status=ROLLBACK_OK ;;
  esac
  printf 'RESULT=%s\n%s\n' "${status}" "${report}" > "${backup}/result.tmp"
  mv -f "${backup}/result.tmp" "${backup}/result"
  echo "$(date -Is) 结论写进 ${backup}/result：RESULT=${status}"
  # 放锁：owner 还是这一次（同一个备份目录）才删。
  local KO_BACKUP=""
  # shellcheck disable=SC1090
  [ -f "${owner_file}" ] && . "${owner_file}" 2>/dev/null
  [ "${KO_BACKUP}" = "${backup}" ] && rm -f "${owner_file}"
  return 0
}

# 起临时单元：what=restart|rollback，delay 秒后动手。单元名先写进 owner，再起单元，中间不会出现没人占锁的空档。
launch() {
  local what="$1" delay="$2" name verb="重启"
  [ "${what}" = rollback ] && verb="回滚并重启"
  name="komo-install-$(date +%Y%m%d%H%M%S)-$$"
  : > "${backup}/restart.log"
  rm -f "${backup}/result"
  write_owner "$$" "${name}"
  sudo -n systemd-run --collect --quiet \
    --unit "${name}" \
    --description "komo 装机后重启 ${unit}（${backup}）" \
    --uid="$(id -u)" --gid="$(id -g)" \
    --setenv=HOME="${HOME}" --setenv=PATH="${PATH}" --setenv=KB_DELAY="${delay}" \
    --setenv=KOMO_INSTALL_LOCK_DIR="${lock_dir}" \
    /bin/bash "${backup}/install-and-restart.sh" --finish "${backup}" "${what}" \
    --unit "${unit}" --url "${url}" --prefix "${prefix}"
  handed=1
  echo "==> 已起临时单元 ${name}：约 ${delay} 秒后${verb} ${unit}，网页不到 200 就自动回滚；结论写进 ${backup}/result"
}

after_launch() {
  if [ -n "${KOMO_RUN:-}" ] || [ "${nowait}" = 1 ]; then
    [ -n "${KOMO_RUN:-}" ] && echo "    本命令所在的 Gateway 也会重启：等重启之后再跑下面这条（没出结果会等，最多 5 分钟），或用 komo automation create 挂一个 precheck 等它。"
    echo "等结果：bash ${backup}/install-and-restart.sh --wait ${backup}"
    echo "回滚：bash ${backup}/install-and-restart.sh --rollback ${backup}"
    exit 0
  fi
  wait_result
}

# ---------------------------------------------------------------- 入口
if [ "${mode}" = finish ]; then
  # shellcheck disable=SC1091
  [ -f "${backup}/info" ] && . "${backup}/info"
  finish
  exit 0
fi

if [ "${mode}" = verify ] || [ "${mode}" = wait ]; then
  if [ -z "${backup}" ]; then backup="$(latest_backup)"; echo "（没给备份目录，用最近一份：${backup}）"; fi
  if [ "${mode}" = wait ]; then wait_result; exit $?; fi
  [ -n "${scope}" ] || die "找不到 systemd 单元 ${unit}"
  verify
  exit $?
fi

if [ "${mode}" = rollback ]; then
  [ -d "${backup}" ] || die "没有这个备份目录：${backup}"
  [ "${scope}" = system ] || die "--rollback 只管系统级单元；用户级的手动：cp -p ${backup}/komo ${prefix}/komo && systemctl --user restart ${unit}"
  need_system_sudo
  acquire_lock
  # 回滚时 restart.log / result 重写，装机那次的留在 *.install.*。
  [ -f "${backup}/restart.log" ] && mv -f "${backup}/restart.log" "${backup}/restart.install.log"
  [ -f "${backup}/result" ] && mv -f "${backup}/result" "${backup}/result.install"
  # 老备份里的脚本可能没有 --finish：换成这一份。
  [ "${self}" = "${backup}/install-and-restart.sh" ] || cp -p "${self}" "${backup}/install-and-restart.sh"
  launch rollback 2
  after_launch
fi

[ -n "${scope}" ] || die "找不到 systemd 单元 ${unit}（系统级和用户级都没有）。这个脚本只管 systemd 装的 Gateway；其它情况用 scripts/install-local.sh。"
command -v curl >/dev/null 2>&1 || die "要 curl 轮询网页，装上再跑"
command -v flock >/dev/null 2>&1 || die "要 flock（util-linux）做安装锁，装上再跑"
[ "${scope}" = system ] && need_system_sudo

root="$(cd "$(dirname "$0")/.." && pwd)"
[ -n "${label}" ] || label="$(git -C "${root}" rev-parse --short HEAD 2>/dev/null || echo local)"
label="$(printf '%s' "${label}" | tr -c 'A-Za-z0-9._-' '-')"
backup="${HOME}/komo-backup-$(date +%Y%m%d-%H%M%S)-${label}"
acquire_lock
mkdir -p "${backup}"
write_owner "$$" ""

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

if [ -n "${check}" ] && ! grep -a -q -- "${check}" "${prefix}/komo"; then
  restore_backup >/dev/null
  die "新二进制里没有「${check}」，已换回备份，没有重启。"
fi

{
  printf 'KB_BUILT=%q\n' "${target_dir}/release/komo"
  printf 'KB_CHECK=%q\n' "${check}"
  printf 'KB_STARTED=%q\n' "$(date '+%Y-%m-%d %H:%M:%S')"
  printf 'KB_COMMIT=%q\n' "$(git -C "${root}" log -1 --format='%h %s' 2>/dev/null | cut -c1-72)"
} > "${backup}/info"

if [ -n "${KOMO_RUN:-}" ]; then launch restart 5; else launch restart 2; fi
after_launch
