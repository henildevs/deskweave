#!/usr/bin/env bash
set -euo pipefail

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

TMP_ROOT="$(mktemp -d /tmp/dw-clip-e2e.XXXXXX)"
PIDS=()

cleanup() {
  local rc=$?
  for pid in "${PIDS[@]:-}"; do
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  rm -rf "$TMP_ROOT"
  exit "$rc"
}
trap cleanup EXIT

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
    sleep 0.1
  done
}

start_daemon() {
  local side="$1" dir="$2" env_kind="$3" env_val="$4" xdg_dir="$5"
  local cfg="${dir}/config" data="${dir}/data" rt="${dir}/runtime" log="${dir}/daemon.log"
  mkdir -p "$cfg" "$data" "$rt"
  chmod 700 "$rt"
  printf '{"mdns":false,"icon":false}\n' > "$cfg/config.json"

  if [[ "$env_kind" == "x11" ]]; then
    env -u WAYLAND_DISPLAY \
      DISPLAY="$env_val" \
      DESKWEAVE_CONFIG_DIR="$cfg" \
      DESKWEAVE_DATA_DIR="$data" \
      DESKWEAVE_RUNTIME_DIR="$rt" \
      DESKWEAVE_TCP_PORT=0 \
      DESKWEAVE_UDP_PORT=0 \
      DESKWEAVE_DISCOVERY_TARGETS="" \
      DESKWEAVE_TEST_MODE=1 \
      DESKWEAVE_LOG=debug \
      "$DAEMON_BIN" >"$log" 2>&1 &
  else
    env -u DISPLAY \
      XDG_RUNTIME_DIR="$xdg_dir" \
      WAYLAND_DISPLAY="$env_val" \
      DESKWEAVE_CONFIG_DIR="$cfg" \
      DESKWEAVE_DATA_DIR="$data" \
      DESKWEAVE_RUNTIME_DIR="$rt" \
      DESKWEAVE_TCP_PORT=0 \
      DESKWEAVE_UDP_PORT=0 \
      DESKWEAVE_DISCOVERY_TARGETS="" \
      DESKWEAVE_TEST_MODE=1 \
      DESKWEAVE_LOG=debug \
      "$DAEMON_BIN" >"$log" 2>&1 &
  fi
  local pid=$!
  PIDS+=("$pid")

  ready() {
    grep -q "ready socket=" "$log" 2>/dev/null
  }
  wait_for "daemon $side ready" 10 ready
  local line
  line="$(grep -m1 "ready socket=" "$log")"
  local dev_id tcp_port
  dev_id="$(printf '%s\n' "$line" | sed -n 's/.*device=\([^ ]*\).*/\1/p')"
  tcp_port="$(printf '%s\n' "$line" | sed -n 's/.*tcp=\([^ ]*\).*/\1/p')"
  eval "PID_${side}=$pid"
  eval "ID_${side}=$dev_id"
  eval "PORT_${side}=$tcp_port"
  eval "LOG_${side}=$log"
  eval "CFG_${side}=$cfg"
  eval "DATA_${side}=$data"
  eval "RT_${side}=$rt"
}

dw_cli() {
  local side="$1"
  shift
  local cfg data rt
  eval "cfg=\$CFG_${side}"
  eval "data=\$DATA_${side}"
  eval "rt=\$RT_${side}"
  DESKWEAVE_CONFIG_DIR="$cfg" DESKWEAVE_DATA_DIR="$data" DESKWEAVE_RUNTIME_DIR="$rt" \
    "$CLI_BIN" "$@"
}

clip_set() {
  local mode="$1" disp="$2" xdg="$3" text="$4"
  if [[ "$mode" == "x11" ]]; then
    printf '%s' "$text" | env -u WAYLAND_DISPLAY DISPLAY="$disp" xclip -selection clipboard >/dev/null 2>&1
  else
    printf '%s' "$text" | env -u DISPLAY XDG_RUNTIME_DIR="$xdg" WAYLAND_DISPLAY="$disp" wl-copy >/dev/null 2>&1
  fi
}

clip_get() {
  local mode="$1" disp="$2" xdg="$3"
  if [[ "$mode" == "x11" ]]; then
    env -u WAYLAND_DISPLAY DISPLAY="$disp" xclip -o -selection clipboard 2>/dev/null || true
  else
    env -u DISPLAY XDG_RUNTIME_DIR="$xdg" WAYLAND_DISPLAY="$disp" wl-paste -n 2>/dev/null || true
  fi
}

clip_set_png() {
  local mode="$1" disp="$2" xdg="$3" file="$4"
  if [[ "$mode" == "x11" ]]; then
    env -u WAYLAND_DISPLAY DISPLAY="$disp" xclip -selection clipboard -t image/png -i "$file" >/dev/null 2>&1
  else
    env -u DISPLAY XDG_RUNTIME_DIR="$xdg" WAYLAND_DISPLAY="$disp" wl-copy -t image/png < "$file" >/dev/null 2>&1
  fi
}

clip_get_png_sha256() {
  local mode="$1" disp="$2" xdg="$3"
  if [[ "$mode" == "x11" ]]; then
    env -u WAYLAND_DISPLAY DISPLAY="$disp" xclip -o -selection clipboard -t image/png 2>/dev/null | sha256sum | awk '{print $1}' || true
  else
    env -u DISPLAY XDG_RUNTIME_DIR="$xdg" WAYLAND_DISPLAY="$disp" wl-paste -t image/png 2>/dev/null | sha256sum | awk '{print $1}' || true
  fi
}

count_clip_logs() {
  local log="$1"
  grep -cE "clipboard: (sent|received)" "$log" 2>/dev/null || true
}

run_pair_test() {
  local mode="$1" disp_a="$2" xdg_a="$3" disp_b="$4" xdg_b="$5"
  local base="${TMP_ROOT}/${mode}"
  local fixture
  fixture="$(cd "$(dirname "$0")/.." && pwd)/crates/deskweave/tests/fixtures/tiny.png"
  local fixture_hash
  fixture_hash="$(sha256sum "$fixture" | awk '{print $1}')"
  mkdir -p "${base}/a" "${base}/b"

  echo "=== clipboard-desktop-test: $mode ==="
  start_daemon A "${base}/a" "$mode" "$disp_a" "$xdg_a"
  start_daemon B "${base}/b" "$mode" "$disp_b" "$xdg_b"

  dw_cli B connect "127.0.0.1:${PORT_A}" >/dev/null
  a_sees_b() {
    dw_cli A devices --json | grep -q "$ID_B"
  }
  wait_for "A sees B ($mode)" 10 a_sees_b

  dw_cli A pair "$ID_B" >/dev/null
  b_sees_req() {
    dw_cli B devices --json | grep -q '"pair_state":"requested_by_peer"'
  }
  wait_for "B sees pair request ($mode)" 10 b_sees_req
  dw_cli B accept "$ID_A" >/dev/null
  both_paired() {
    dw_cli A devices --json | grep -q '"pair_state":"paired"' &&
      dw_cli B devices --json | grep -q '"pair_state":"paired"'
  }
  wait_for "A and B paired ($mode)" 10 both_paired

  dw_cli A allow "$ID_B" clipboard
  dw_cli B allow "$ID_A" clipboard
  sleep 1  # each change ends the link, and a second one within 0.5 s is refused
  dw_cli B connect "127.0.0.1:${PORT_A}" >/dev/null
  both_connected() {
    dw_cli A devices --json | grep -q '"connected":true' &&
      dw_cli B devices --json | grep -q '"connected":true'
  }
  wait_for "A and B connected again ($mode)" 10 both_connected

  local out_a out_b
  out_a="$(dw_cli A clipboard)"
  out_b="$(dw_cli B clipboard)"
  echo "  A: $out_a"
  echo "  B: $out_b"
  if [[ "$mode" == "x11" ]]; then
    grep -q "backend x11" <<<"$out_a"
    grep -q "backend x11" <<<"$out_b"
  else
    grep -qE "backend wayland-(ext|wlr)" <<<"$out_a"
    grep -qE "backend wayland-(ext|wlr)" <<<"$out_b"
  fi

  local msg_ab="from-A-to-B-hello-✓"
  clip_set "$mode" "$disp_a" "$xdg_a" "$msg_ab"
  b_has_ab() {
    [[ "$(clip_get "$mode" "$disp_b" "$xdg_b")" == "$msg_ab" ]]
  }
  wait_for "B receives A's copy ($mode)" 3 b_has_ab

  # Ensure no echo loop for 2 s.
  local ca cb ca2 cb2
  ca="$(count_clip_logs "$LOG_A")"
  cb="$(count_clip_logs "$LOG_B")"
  sleep 2
  ca2="$(count_clip_logs "$LOG_A")"
  cb2="$(count_clip_logs "$LOG_B")"
  if [[ "$ca" != "$ca2" || "$cb" != "$cb2" ]]; then
    echo "error: echo loop detected after A->B ($mode): A $ca->$ca2, B $cb->$cb2" >&2
    exit 1
  fi
  [[ "$(clip_get "$mode" "$disp_a" "$xdg_a")" == "$msg_ab" ]]
  [[ "$(clip_get "$mode" "$disp_b" "$xdg_b")" == "$msg_ab" ]]

  local msg_ba="from-B-to-A-world-é"
  clip_set "$mode" "$disp_b" "$xdg_b" "$msg_ba"
  a_has_ba() {
    [[ "$(clip_get "$mode" "$disp_a" "$xdg_a")" == "$msg_ba" ]]
  }
  wait_for "A receives B's copy ($mode)" 3 a_has_ba

  ca="$(count_clip_logs "$LOG_A")"
  cb="$(count_clip_logs "$LOG_B")"
  sleep 2
  ca2="$(count_clip_logs "$LOG_A")"
  cb2="$(count_clip_logs "$LOG_B")"
  if [[ "$ca" != "$ca2" || "$cb" != "$cb2" ]]; then
    echo "error: echo loop detected after B->A ($mode): A $ca->$ca2, B $cb->$cb2" >&2
    exit 1
  fi
  [[ "$(clip_get "$mode" "$disp_a" "$xdg_a")" == "$msg_ba" ]]
  [[ "$(clip_get "$mode" "$disp_b" "$xdg_b")" == "$msg_ba" ]]

  # Never log clipboard text.
  if grep -qF "$msg_ab" "$LOG_A" "$LOG_B" || grep -qF "$msg_ba" "$LOG_A" "$LOG_B"; then
    echo "error: clipboard text leaked into daemon logs ($mode)" >&2
    exit 1
  fi

  # PNG round trip A -> B -> A.
  grep -q "images on" <<<"$out_a"
  grep -q "images on" <<<"$out_b"

  # Clear clipboard text first, then copy PNG on A.
  clip_set_png "$mode" "$disp_a" "$xdg_a" "$fixture"
  b_has_png() {
    [[ "$(clip_get_png_sha256 "$mode" "$disp_b" "$xdg_b")" == "$fixture_hash" ]]
  }
  wait_for "B receives A's PNG ($mode)" 5 b_has_png

  ca="$(count_clip_logs "$LOG_A")"
  cb="$(count_clip_logs "$LOG_B")"
  sleep 2
  ca2="$(count_clip_logs "$LOG_A")"
  cb2="$(count_clip_logs "$LOG_B")"
  if [[ "$ca" != "$ca2" || "$cb" != "$cb2" ]]; then
    echo "error: image echo loop detected after A->B ($mode): A $ca->$ca2, B $cb->$cb2" >&2
    exit 1
  fi

  # B -> A with a slightly modified PNG so the SHA-256 guard allows it.
  local fixture_b="${base}/tiny-b.png"
  cp "$fixture" "$fixture_b"
  printf 'X' >> "$fixture_b"
  local fixture_b_hash
  fixture_b_hash="$(sha256sum "$fixture_b" | awk '{print $1}')"
  clip_set_png "$mode" "$disp_b" "$xdg_b" "$fixture_b"
  a_has_png_b() {
    [[ "$(clip_get_png_sha256 "$mode" "$disp_a" "$xdg_a")" == "$fixture_b_hash" ]]
  }
  wait_for "A receives B's PNG ($mode)" 5 a_has_png_b

  ca="$(count_clip_logs "$LOG_A")"
  cb="$(count_clip_logs "$LOG_B")"
  sleep 2
  ca2="$(count_clip_logs "$LOG_A")"
  cb2="$(count_clip_logs "$LOG_B")"
  if [[ "$ca" != "$ca2" || "$cb" != "$cb2" ]]; then
    echo "error: image echo loop detected after B->A ($mode): A $ca->$ca2, B $cb->$cb2" >&2
    exit 1
  fi

  # Never log filenames (.png) in daemon logs.
  if grep -qE "\.png|\.PNG" "$LOG_A" "$LOG_B"; then
    echo "error: image filename leaked into daemon logs ($mode)" >&2
    exit 1
  fi

  dw_cli A stop >/dev/null || true
  dw_cli B stop >/dev/null || true
  wait "$PID_A" || true
  wait "$PID_B" || true
  echo "  $mode: ok"
}

find_wayland_sock() {
  local dir="$1"
  find "$dir" -maxdepth 1 -type s -name 'wayland-*' -printf '%f\n' | head -n 1
}

# --- X11 test (two Xvfb servers) ---
mkdir -p "${TMP_ROOT}/x11-a" "${TMP_ROOT}/x11-b"
Xvfb :91 -screen 0 640x480x24 -nolisten tcp >"${TMP_ROOT}/xvfb-91.log" 2>&1 &
PIDS+=($!)
Xvfb :92 -screen 0 640x480x24 -nolisten tcp >"${TMP_ROOT}/xvfb-92.log" 2>&1 &
PIDS+=($!)
x_ready() {
  [[ -S /tmp/.X11-unix/X91 && -S /tmp/.X11-unix/X92 ]]
}
wait_for "Xvfb :91 and :92" 10 x_ready
run_pair_test "x11" ":91" "" ":92" ""

# --- Wayland test (two headless sways) ---
if command -v sway >/dev/null 2>&1 && command -v wl-copy >/dev/null 2>&1 && command -v wl-paste >/dev/null 2>&1; then
  XDG_WL_A="${TMP_ROOT}/wl-a"
  XDG_WL_B="${TMP_ROOT}/wl-b"
  mkdir -p "$XDG_WL_A" "$XDG_WL_B"
  chmod 700 "$XDG_WL_A" "$XDG_WL_B"
  SWAY_CFG="${TMP_ROOT}/sway.conf"
  printf 'xwayland disable\noutput * resolution 640x480\n' > "$SWAY_CFG"

  env -u DISPLAY -u WAYLAND_DISPLAY \
    XDG_RUNTIME_DIR="$XDG_WL_A" \
    WLR_BACKENDS=headless \
    WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c "$SWAY_CFG" >"${TMP_ROOT}/sway-a.log" 2>&1 &
  PIDS+=($!)
  env -u DISPLAY -u WAYLAND_DISPLAY \
    XDG_RUNTIME_DIR="$XDG_WL_B" \
    WLR_BACKENDS=headless \
    WLR_LIBINPUT_NO_DEVICES=1 \
    sway -c "$SWAY_CFG" >"${TMP_ROOT}/sway-b.log" 2>&1 &
  PIDS+=($!)

  wl_ready() {
    [[ -n "$(find_wayland_sock "$XDG_WL_A")" && -n "$(find_wayland_sock "$XDG_WL_B")" ]]
  }
  wait_for "headless sway A and B" 10 wl_ready
  SOCK_A="$(find_wayland_sock "$XDG_WL_A")"
  SOCK_B="$(find_wayland_sock "$XDG_WL_B")"
  run_pair_test "wayland" "$SOCK_A" "$XDG_WL_A" "$SOCK_B" "$XDG_WL_B"
elif [[ "${DESKWEAVE_REQUIRE_WAYLAND:-0}" == "1" ]]; then
  echo "error: sway/wl-clipboard required but not installed" >&2
  exit 1
else
  echo "=== clipboard-desktop-test: wayland skipped (sway/wl-clipboard not installed) ==="
fi

echo "clipboard-desktop-test: passed"
