# What the two interop scripts share. They read it with `source`, with their own <target-dir>.
# shellcheck shell=bash
if [[ $# -ne 1 ]]; then
  echo "Usage: $0 <target-dir>" >&2
  exit 2
fi

TARGET_DIR="$(cd "${1%/}" && pwd)"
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

TMP_ROOT="$(mktemp -d /tmp/dw-interop.XXXXXX)"
mkdir -p "${TMP_ROOT}/home" "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
chmod 700 "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-rt" "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data"

export HOME="${TMP_ROOT}/home"
export XDG_RUNTIME_DIR="${TMP_ROOT}/xdg"
export DESKWEAVE_CONFIG_DIR="${TMP_ROOT}/dw-cfg"
export DESKWEAVE_DATA_DIR="${TMP_ROOT}/dw-data"
export DESKWEAVE_RUNTIME_DIR="${TMP_ROOT}/dw-rt"
export DESKWEAVE_UDP_PORT=0
export DESKWEAVE_DISCOVERY_TARGETS=""
export DAEMON_BIN CLI_BIN TMP_ROOT

wait_for() {
  local desc="$1" timeout_s="$2"
  shift 2
  local deadline=$(( $(date +%s) + timeout_s ))
  while true; do
    if "$@"; then
      return 0
    fi
    if (( $(date +%s) >= deadline )); then
      echo "TIMEOUT waiting for: $desc" >&2
      return 1
    fi
    sleep 0.2
  done
}

start_deskweaved() {
  local start_line=1
  if [[ -f "$DW_LOG" ]]; then
    start_line=$(( $(wc -l < "$DW_LOG") + 1 ))
  fi
  "$DAEMON_BIN" >>"$DW_LOG" 2>&1 &
  DW_PID=$!
  local ready_line=""
  local deadline=$(( $(date +%s) + 10 ))
  while true; do
    if ! kill -0 "$DW_PID" 2>/dev/null; then
      echo "deskweaved exited early" >&2
      return 1
    fi
    ready_line="$(tail -n +"$start_line" "$DW_LOG" | grep -m1 "ready socket=" || true)"
    if [[ -n "$ready_line" ]]; then
      break
    fi
    if (( $(date +%s) >= deadline )); then
      echo "TIMEOUT waiting for deskweaved ready line" >&2
      return 1
    fi
    sleep 0.1
  done
  DW_ID="$(printf "%s\n" "$ready_line" | sed -n "s/.*device=\([^ ]*\).*/\1/p")"
  if [[ -z "$DW_ID" ]]; then
    echo "Could not parse device ID from ready line: $ready_line" >&2
    return 1
  fi
}

dw_device_field() {
  local id="$1" field="$2"
  "$CLI_BIN" devices --json | python3 -c '
import json, sys
arr = json.load(sys.stdin)
for d in arr:
    if d.get("id") == sys.argv[1]:
        v = d.get(sys.argv[2])
        print("" if v is None else (str(v).lower() if isinstance(v, bool) else v))
        sys.exit(0)
sys.exit(1)
' "$id" "$field" 2>/dev/null || true
}

# Also for a shell that a script starts.
export -f wait_for start_deskweaved dw_device_field
