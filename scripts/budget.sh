#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "Usage: $0 <target-dir>" >&2
  exit 2
fi

TARGET_DIR="${1%/}"
DAEMON_BIN="${TARGET_DIR}/deskweaved"
CLI_BIN="${TARGET_DIR}/deskweave"

if [[ ! -x "$DAEMON_BIN" ]]; then
  echo "error: missing executable ${DAEMON_BIN}" >&2
  exit 1
fi
if [[ ! -x "$CLI_BIN" ]]; then
  echo "error: missing executable ${CLI_BIN}" >&2
  exit 1
fi

OS="$(uname -s)"
ARCH="$(uname -m)"

MAX_CLI_BYTES=2621440
MAX_CPU_MS=20
if [[ "$OS" == "Linux" ]]; then
  # Linux links the RemoteDesktop portal stack (zbus/ashpd via input-emulation),
  # which adds ~1.1 MiB over macOS (kept at 4 MiB).
  MAX_DAEMON_BYTES=6291456
  # Total RSS is mostly code pages shared with the page cache, and swings by several 100 KiB from
  # run to run: a backstop. What the daemon allocates itself is the strict, repeatable limit.
  MAX_RSS_KIB=7168
  MAX_ANON_KIB=1024
elif [[ "$OS" == "Darwin" ]]; then
  MAX_DAEMON_BYTES=4194304
  MAX_RSS_KIB=8192
else
  echo "error: unsupported OS: ${OS}" >&2
  exit 1
fi

TMP_BASE="$(mktemp -d /tmp/dwb.XXXXXX)"
RUNTIME_DIR="${TMP_BASE}/runtime"
export DESKWEAVE_RUNTIME_DIR="$RUNTIME_DIR"
export DESKWEAVE_CONFIG_DIR="${TMP_BASE}/config"
export DESKWEAVE_DATA_DIR="${TMP_BASE}/data"
export DESKWEAVE_DISCOVERY_TARGETS=""
SOCK_PATH="${RUNTIME_DIR}/ctl.sock"
DAEMON_PID=""

cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill "$DAEMON_PID" 2>/dev/null || true
    wait "$DAEMON_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_BASE"
}
wait_ready() {  # wait_ready <log-file> <pid>: until the daemon logs its ready line (30 s)
  for _ in $(seq 1 300); do
    grep -q "ready socket=" "$1" 2>/dev/null && return 0
    kill -0 "$2" 2>/dev/null || { echo "error: deskweaved exited before it was ready" >&2; return 1; }
    sleep 0.1
  done
  echo "error: deskweaved was not ready after 30 s" >&2; return 1
}
step() { echo "[$(date +%H:%M:%S.%N | cut -c1-12)] $*" >&2; }
on_error() {
  echo "budget.sh: failed at line $1: $2" >&2
  for f in "${DAEMON_LOG:-}" "${DAEMON_LOG:-}.clip" "${DAEMON_LOG:-}.kvm"; do
    [[ -n "$f" && -s "$f" ]] && { echo "--- last 60 lines of $f ---" >&2; tail -n 60 "$f" >&2; }
  done
}
trap 'on_error $LINENO "$BASH_COMMAND"' ERR
trap cleanup EXIT

read_cpu_ms() {
  local pid="$1"
  if [[ "$OS" == "Linux" ]]; then
    local ticks clk_tck
    ticks="$(awk -F') ' '{print $2}' "/proc/${pid}/stat" | awk '{print $12 + $13}')"
    clk_tck="$(getconf CLK_TCK)"
    LC_ALL=C awk -v t="$ticks" -v c="$clk_tck" 'BEGIN { printf "%d", (t * 1000) / c + 0.5 }'
  else
    local raw
    raw="$(ps -o time= -p "$pid" | tr -d '[:space:]')"
    LC_ALL=C awk -v s="$raw" 'BEGIN {
      n = split(s, parts, ":")
      sec = 0
      for (i = 1; i <= n; i++) {
        sec = sec * 60 + parts[i]
      }
      printf "%d", sec * 1000 + 0.5
    }'
  fi
}

daemon_bytes="$(wc -c < "$DAEMON_BIN" | tr -d '[:space:]')"
cli_bytes="$(wc -c < "$CLI_BIN" | tr -d '[:space:]')"

DAEMON_LOG="$(mktemp /tmp/dwb-daemon.XXXXXX)"
"$DAEMON_BIN" >"$DAEMON_LOG" 2>&1 &
DAEMON_PID=$!

for _ in $(seq 1 100); do
  if [[ -S "$SOCK_PATH" ]]; then
    break
  fi
  if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
    echo "error: deskweaved exited before creating ${SOCK_PATH}" >&2
    exit 1
  fi
  sleep 0.05
done

if [[ ! -S "$SOCK_PATH" ]]; then
  echo "error: timed out waiting for ${SOCK_PATH}" >&2
  exit 1
fi

run_cli() {
  local label="$1"
  shift
  if ! "$@"; then
    echo "error: CLI command failed: ${label} ($*)" >&2
    exit 1
  fi
}

wait_ready "$DAEMON_LOG" "$DAEMON_PID"
step "status (first daemon)"; run_cli "status (first daemon)" "$CLI_BIN" status >/dev/null

sleep 10
rss_kib="$(ps -o rss= -p "$DAEMON_PID" | tr -d '[:space:]')"
anon_kib=""
[[ "$OS" == "Linux" ]] && anon_kib="$(awk '/^RssAnon:/ {print $2}' "/proc/${DAEMON_PID}/status")"

cpu_before="$(read_cpu_ms "$DAEMON_PID")"
sleep 30
cpu_after="$(read_cpu_ms "$DAEMON_PID")"
cpu_delta_ms=$((cpu_after - cpu_before))

threads=""
if [[ "$OS" == "Linux" ]]; then
  threads="$(awk '/^Threads:/ {print $2}' "/proc/${DAEMON_PID}/status")"
fi

step "stop (first daemon)"; run_cli "stop (first daemon)" "$CLI_BIN" stop >/dev/null
wait "$DAEMON_PID"
DAEMON_PID=""

failed=0
rows=()

check_le() {
  local label="$1" measured="$2" limit="$3" unit="$4"
  local status="ok"
  if (( measured > limit )); then
    status="OVER"
    failed=1
  fi
  rows+=("| ${label} | ${measured} ${unit} | <= ${limit} ${unit} | ${status} |")
}

check_anon() {  # check_anon <label> <pid>; Linux only
  check_le "$1" "$(awk '/^RssAnon:/ {print $2}' "/proc/$2/status")" "$MAX_ANON_KIB" "KiB"
}

check_eq() {
  local label="$1" measured="$2" expected="$3"
  local status="ok"
  if (( measured != expected )); then
    status="OVER"
    failed=1
  fi
  rows+=("| ${label} | ${measured} | = ${expected} | ${status} |")
}

check_le "\`deskweaved\` file size" "$daemon_bytes" "$MAX_DAEMON_BYTES" "bytes"
check_le "\`deskweave\` file size" "$cli_bytes" "$MAX_CLI_BYTES" "bytes"
check_le "\`deskweaved\` RSS after 10 s idle" "$rss_kib" "$MAX_RSS_KIB" "KiB"
check_le "\`deskweaved\` CPU time over 30 s idle" "$cpu_delta_ms" "$MAX_CPU_MS" "ms"
if [[ "$OS" == "Linux" ]]; then
  check_le "\`deskweaved\` own memory after 10 s idle" "$anon_kib" "$MAX_ANON_KIB" "KiB"
  check_eq "\`deskweaved\` thread count" "$threads" 1
else
  rows+=("| \`deskweaved\` thread count | n/a | not checked | ok |")
fi

# Second measurement: clipboard sync on, no peers.
TMP_CLIP="$(mktemp -d /tmp/dwb-clip.XXXXXX)"
CLIP_RT="${TMP_CLIP}/runtime"
CLIP_CFG="${TMP_CLIP}/config"
CLIP_DATA="${TMP_CLIP}/data"
CLIP_SOCK="${CLIP_RT}/ctl.sock"
mkdir -p "$CLIP_CFG"
printf '{"clipboard":{"sync":true}}\n' > "${CLIP_CFG}/config.json"

clip_cleanup() {
  if [[ -n "${CLIP_DAEMON_PID:-}" ]] && kill -0 "$CLIP_DAEMON_PID" 2>/dev/null; then
    kill "$CLIP_DAEMON_PID" 2>/dev/null || true
    wait "$CLIP_DAEMON_PID" 2>/dev/null || true
  fi
  if [[ -n "${XVFB_PID:-}" ]] && kill -0 "$XVFB_PID" 2>/dev/null; then
    kill "$XVFB_PID" 2>/dev/null || true
    wait "$XVFB_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_CLIP"
}

TMP_KVM=""
KVM_DAEMON_PID=""
KVM_XVFB_PID=""
kvm_cleanup() {
  if [[ -n "${KVM_DAEMON_PID:-}" ]] && kill -0 "$KVM_DAEMON_PID" 2>/dev/null; then
    kill "$KVM_DAEMON_PID" 2>/dev/null || true
    wait "$KVM_DAEMON_PID" 2>/dev/null || true
  fi
  if [[ -n "${KVM_XVFB_PID:-}" ]] && kill -0 "$KVM_XVFB_PID" 2>/dev/null; then
    kill "$KVM_XVFB_PID" 2>/dev/null || true
    wait "$KVM_XVFB_PID" 2>/dev/null || true
  fi
  if [[ -n "${TMP_KVM:-}" ]]; then
    rm -rf "$TMP_KVM"
  fi
}
trap 'kvm_cleanup; clip_cleanup; cleanup' EXIT

if [[ "$OS" == "Linux" ]]; then
  if command -v Xvfb >/dev/null 2>&1; then
    CLIP_DISP=":97"
    Xvfb "$CLIP_DISP" -screen 0 640x480x24 -nolisten tcp >/dev/null 2>&1 &
    XVFB_PID=$!
    for _ in $(seq 1 100); do
      [[ -S "/tmp/.X11-unix/X97" ]] && break
      sleep 0.05
    done
    env -u WAYLAND_DISPLAY DISPLAY="$CLIP_DISP" \
      DESKWEAVE_RUNTIME_DIR="$CLIP_RT" \
      DESKWEAVE_CONFIG_DIR="$CLIP_CFG" \
      DESKWEAVE_DATA_DIR="$CLIP_DATA" \
      DESKWEAVE_DISCOVERY_TARGETS="" \
      "$DAEMON_BIN" >"${DAEMON_LOG}.clip" 2>&1 &
    CLIP_DAEMON_PID=$!
  else
    rows+=("| RSS with clipboard sync on, no peers | skipped (no Xvfb) | <= ${MAX_RSS_KIB} KiB | ok |")
    CLIP_DAEMON_PID=""
  fi
else
  DESKWEAVE_RUNTIME_DIR="$CLIP_RT" \
    DESKWEAVE_CONFIG_DIR="$CLIP_CFG" \
    DESKWEAVE_DATA_DIR="$CLIP_DATA" \
    DESKWEAVE_DISCOVERY_TARGETS="" \
    "$DAEMON_BIN" >"${DAEMON_LOG}.clip" 2>&1 &
  CLIP_DAEMON_PID=$!
fi

if [[ -n "${CLIP_DAEMON_PID:-}" ]]; then
  for _ in $(seq 1 100); do
    if [[ -S "$CLIP_SOCK" ]]; then
      break
    fi
    if ! kill -0 "$CLIP_DAEMON_PID" 2>/dev/null; then
      echo "error: sync-on deskweaved exited before creating ${CLIP_SOCK}" >&2
      exit 1
    fi
    sleep 0.05
  done
  if [[ ! -S "$CLIP_SOCK" ]]; then
    echo "error: timed out waiting for sync-on ${CLIP_SOCK}" >&2
    exit 1
  fi

  wait_ready "${DAEMON_LOG}.clip" "$CLIP_DAEMON_PID"
  step "clipboard (sync-on daemon)"
  clip_status="$(DESKWEAVE_RUNTIME_DIR="$CLIP_RT" DESKWEAVE_CONFIG_DIR="$CLIP_CFG" DESKWEAVE_DATA_DIR="$CLIP_DATA" "$CLI_BIN" clipboard)" || {
    echo "error: CLI command failed: deskweave clipboard (sync-on daemon)" >&2
    exit 1
  }
  echo "sync-on clipboard: ${clip_status}" >&2
  if [[ "$OS" == "Linux" ]]; then
    sleep 10
    clip_rss_kib="$(ps -o rss= -p "$CLIP_DAEMON_PID" | tr -d '[:space:]')"
    clip_threads="$(awk '/^Threads:/ {print $2}' "/proc/${CLIP_DAEMON_PID}/status")"
    check_le "RSS with clipboard sync on, no peers" "$clip_rss_kib" "$MAX_RSS_KIB" "KiB"
    check_anon "Own memory with clipboard sync on, no peers" "$CLIP_DAEMON_PID"
    check_eq "\`deskweaved\` thread count (clipboard sync on)" "$clip_threads" 1
  else
    clip_cpu_before="$(read_cpu_ms "$CLIP_DAEMON_PID")"
    sleep 30
    clip_cpu_after="$(read_cpu_ms "$CLIP_DAEMON_PID")"
    clip_cpu_delta_ms=$((clip_cpu_after - clip_cpu_before))
    check_le "CPU time over 30 s (clipboard sync on, no peers)" "$clip_cpu_delta_ms" "$MAX_CPU_MS" "ms"
  fi

  run_cli "stop (sync-on daemon)" env DESKWEAVE_RUNTIME_DIR="$CLIP_RT" DESKWEAVE_CONFIG_DIR="$CLIP_CFG" DESKWEAVE_DATA_DIR="$CLIP_DATA" "$CLI_BIN" stop >/dev/null
  wait "$CLIP_DAEMON_PID"
  CLIP_DAEMON_PID=""
fi

# Third measurement (Linux): mouse and keyboard receiving on, no session.
if [[ "$OS" == "Linux" ]]; then
  if command -v Xvfb >/dev/null 2>&1; then
    TMP_KVM="$(mktemp -d /tmp/dwb-kvm.XXXXXX)"
    KVM_RT="${TMP_KVM}/runtime"
    KVM_CFG="${TMP_KVM}/config"
    KVM_DATA="${TMP_KVM}/data"
    KVM_SOCK="${KVM_RT}/ctl.sock"
    mkdir -p "$KVM_CFG"
    printf '{"kvm":{"receive":true}}\n' > "${KVM_CFG}/config.json"

    KVM_DISP=":96"
    Xvfb "$KVM_DISP" -screen 0 640x480x24 -nolisten tcp >/dev/null 2>&1 &
    KVM_XVFB_PID=$!
    for _ in $(seq 1 100); do
      [[ -S "/tmp/.X11-unix/X96" ]] && break
      sleep 0.05
    done
    env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE -u DBUS_SESSION_BUS_ADDRESS DISPLAY="$KVM_DISP" \
      DESKWEAVE_RUNTIME_DIR="$KVM_RT" \
      DESKWEAVE_CONFIG_DIR="$KVM_CFG" \
      DESKWEAVE_DATA_DIR="$KVM_DATA" \
      DESKWEAVE_DISCOVERY_TARGETS="" \
      "$DAEMON_BIN" >"${DAEMON_LOG}.kvm" 2>&1 &
    KVM_DAEMON_PID=$!

    for _ in $(seq 1 100); do
      if [[ -S "$KVM_SOCK" ]]; then
        break
      fi
      if ! kill -0 "$KVM_DAEMON_PID" 2>/dev/null; then
        echo "error: kvm-on deskweaved exited before creating ${KVM_SOCK}" >&2
        exit 1
      fi
      sleep 0.05
    done
    if [[ ! -S "$KVM_SOCK" ]]; then
      echo "error: timed out waiting for kvm-on ${KVM_SOCK}" >&2
      exit 1
    fi

    wait_ready "${DAEMON_LOG}.kvm" "$KVM_DAEMON_PID"
    step "kvm (receive-on daemon)"
    for _ in $(seq 1 50); do  # the backend opens in the background
      kvm_status="$(DESKWEAVE_RUNTIME_DIR="$KVM_RT" DESKWEAVE_CONFIG_DIR="$KVM_CFG" DESKWEAVE_DATA_DIR="$KVM_DATA" "$CLI_BIN" kvm)" || {
        echo "error: CLI command failed: deskweave kvm (receive-on daemon)" >&2
        exit 1
      }
      [[ "$kvm_status" == *"backend x11"* ]] && break
      sleep 0.1
    done
    echo "receive-on kvm: ${kvm_status}" >&2
    [[ "$kvm_status" == *"backend x11"* ]] || { echo "error: receiving did not start" >&2; exit 1; }
    sleep 10
    kvm_rss_kib="$(ps -o rss= -p "$KVM_DAEMON_PID" | tr -d '[:space:]')"
    kvm_threads="$(awk '/^Threads:/ {print $2}' "/proc/${KVM_DAEMON_PID}/status")"
    check_le "RSS with mouse and keyboard receiving on, no session" "$kvm_rss_kib" "$MAX_RSS_KIB" "KiB"
    check_anon "Own memory with mouse and keyboard receiving on, no session" "$KVM_DAEMON_PID"
    check_eq "\`deskweaved\` thread count (KVM receive on)" "$kvm_threads" 1

    run_cli "stop (kvm-on daemon)" env DESKWEAVE_RUNTIME_DIR="$KVM_RT" DESKWEAVE_CONFIG_DIR="$KVM_CFG" DESKWEAVE_DATA_DIR="$KVM_DATA" "$CLI_BIN" stop >/dev/null
    wait "$KVM_DAEMON_PID"
    KVM_DAEMON_PID=""
  else
    rows+=("| RSS with mouse and keyboard receiving on, no session | skipped (no Xvfb) | <= ${MAX_RSS_KIB} KiB | ok |")
  fi
fi

table="$(printf '%s\n' \
  "| Check | Measured | Budget | Status |" \
  "|---|---|---|---|" \
  "${rows[@]}")"

printf '%s\n' "$table"

if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    printf '## Budget: %s %s\n\n' "$OS" "$ARCH"
    printf '%s\n\n' "$table"
  } >> "$GITHUB_STEP_SUMMARY"
fi

if (( failed != 0 )); then
  exit 1
fi
