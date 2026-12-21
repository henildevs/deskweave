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

MAX_DAEMON_BYTES=4194304
MAX_CLI_BYTES=2621440
MAX_CPU_MS=20
if [[ "$OS" == "Linux" ]]; then
  MAX_RSS_KIB=6144
elif [[ "$OS" == "Darwin" ]]; then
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

"$DAEMON_BIN" >/dev/null 2>&1 &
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

"$CLI_BIN" status >/dev/null

sleep 10
rss_kib="$(ps -o rss= -p "$DAEMON_PID" | tr -d '[:space:]')"

cpu_before="$(read_cpu_ms "$DAEMON_PID")"
sleep 30
cpu_after="$(read_cpu_ms "$DAEMON_PID")"
cpu_delta_ms=$((cpu_after - cpu_before))

threads=""
if [[ "$OS" == "Linux" ]]; then
  threads="$(awk '/^Threads:/ {print $2}' "/proc/${DAEMON_PID}/status")"
fi

"$CLI_BIN" stop >/dev/null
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
  check_eq "\`deskweaved\` thread count" "$threads" 1
else
  rows+=("| \`deskweaved\` thread count | n/a | not checked | ok |")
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
