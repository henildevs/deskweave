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

TMP_ROOT="$(mktemp -d /tmp/dw-interop.XXXXXX)"
mkdir -p "${TMP_ROOT}/home" "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
chmod 700 "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-rt"

cleanup_root() {
  rm -rf "$TMP_ROOT"
}
trap cleanup_root EXIT

echo "Step 1-2: Starting isolated D-Bus session"
export HOME="${TMP_ROOT}/home"
export XDG_RUNTIME_DIR="${TMP_ROOT}/xdg"
export DESKWEAVE_CONFIG_DIR="${TMP_ROOT}/dw-cfg"
export DESKWEAVE_DATA_DIR="${TMP_ROOT}/dw-data"
export DESKWEAVE_RUNTIME_DIR="${TMP_ROOT}/dw-rt"
export DESKWEAVE_TCP_PORT=1717
export DESKWEAVE_UDP_PORT=0
export DESKWEAVE_DISCOVERY_TARGETS=""
export DESKWEAVE_LOG=debug
export QT_QPA_PLATFORM=offscreen
export QT_LOGGING_RULES="kdeconnect.*.debug=true"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DAEMON_BIN CLI_BIN TMP_ROOT REPO_ROOT

dbus-run-session -- bash -euo pipefail -c '
  KDE_LOG="${TMP_ROOT}/kdeconnectd.log"
  DW_LOG="${TMP_ROOT}/deskweaved.log"
  KDE_PID=""
  DW_PID=""

  dump_logs() {
    echo "=== Last 200 lines of kdeconnectd.log ===" >&2
    tail -n 200 "$KDE_LOG" >&2 || true
    echo "=== Last 200 lines of deskweaved.log ===" >&2
    tail -n 200 "$DW_LOG" >&2 || true
  }

  cleanup() {
    local rc=$?
    if (( rc != 0 )); then
      dump_logs
    fi
    if [[ -n "$DW_PID" ]] && kill -0 "$DW_PID" 2>/dev/null; then
      kill "$DW_PID" 2>/dev/null || true
      wait "$DW_PID" 2>/dev/null || true
    fi
    if [[ -n "$KDE_PID" ]] && kill -0 "$KDE_PID" 2>/dev/null; then
      kill "$KDE_PID" 2>/dev/null || true
      wait "$KDE_PID" 2>/dev/null || true
    fi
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
      sleep 0.2
    done
  }

  start_deskweaved() {
    local start_line=1
    if [[ -f "$DW_LOG" ]]; then
      start_line=$(( $(wc -l < "$DW_LOG") + 1 ))
    fi
    "$DW_BIN" >>"$DW_LOG" 2>&1 &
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
  DW_BIN="$DAEMON_BIN"

  dw_device_field() {
    local id="$1" field="$2"
    "$CLI_BIN" devices --json | python3 -c "
import json, sys
arr = json.load(sys.stdin)
for d in arr:
    if d.get(\"id\") == sys.argv[1]:
        v = d.get(sys.argv[2])
        print(\"\" if v is None else (str(v).lower() if isinstance(v, bool) else v))
        sys.exit(0)
sys.exit(1)
" "$id" "$field" 2>/dev/null || true
  }

  kde_is_paired() {
    local id="$1"
    kdeconnect-cli -l 2>/dev/null | grep "$id" | grep -qi "paired"
  }

  echo "Step 3: Starting kdeconnectd"
  KDE_BIN="$(command -v kdeconnectd || find /usr/lib -name kdeconnectd -type f | head -1)"
  if [[ -z "$KDE_BIN" ]]; then
    echo "error: kdeconnectd not found" >&2
    exit 1
  fi
  "$KDE_BIN" >"$KDE_LOG" 2>&1 &
  KDE_PID=$!

  kde_bus_ready() {
    gdbus call --session --dest org.freedesktop.DBus \
      --object-path /org/freedesktop/DBus \
      --method org.freedesktop.DBus.NameHasOwner \
      org.kde.kdeconnect 2>/dev/null | grep -q "true"
  }
  wait_for "org.kde.kdeconnect D-Bus name" 10 kde_bus_ready

  KDE_ID=""
  get_kde_id() {
    KDE_ID="$(kdeconnect-cli --my-id 2>/dev/null | tr -d "[:space:]" || true)"
    [[ -n "$KDE_ID" ]]
  }
  wait_for "kdeconnect-cli --my-id" 10 get_kde_id
  echo "  KDE_ID=$KDE_ID"

  echo "Step 4: Starting deskweaved (mDNS off for manual-connect steps 1-12)"
  printf "{\"mdns\":false}\n" > "${TMP_ROOT}/dw-cfg/config.json"
  start_deskweaved
  echo "  DW_ID=$DW_ID"

  echo "Step 5: Connecting deskweave to 127.0.0.1:1716"
  "$CLI_BIN" connect 127.0.0.1:1716
  # PLAN-QUESTION: Plan 02 step 5 checks `kdeconnect-cli -a --id-only`, but in kdeconnect-kde
  # cli/kdeconnect-cli.cpp lines 128-133 `-a` calls iface.devices(true, true) (onlyPaired=true),
  # so an unpaired device never appears under `-a`. Check `-l` for reachable in step 5 instead.
  step5_ok() {
    kdeconnect-cli -l 2>/dev/null | grep "$DW_ID" | grep -qi "reachable" &&
      [[ "$(dw_device_field "$KDE_ID" connected)" == "true" ]]
  }
  wait_for "both sides connected" 10 step5_ok

  echo "Step 6: KDE initiates pairing, deskweave accepts"
  kdeconnect-cli -d "$DW_ID" --pair
  step6_req_ok() {
    [[ "$(dw_device_field "$KDE_ID" pair_state)" == "requested_by_peer" ]]
  }
  wait_for "deskweave sees requested_by_peer" 10 step6_req_ok
  "$CLI_BIN" accept "$KDE_ID"
  step6_ok() {
    kdeconnect-cli -a --id-only 2>/dev/null | grep -Fxq "$DW_ID" &&
      kde_is_paired "$DW_ID" &&
      [[ "$(dw_device_field "$KDE_ID" pair_state)" == "paired" ]]
  }
  wait_for "both sides paired" 10 step6_ok

  echo "Step 7: Ping from KDE to deskweave"
  kdeconnect-cli -d "$DW_ID" --ping
  step7_ok() {
    local count
    count="$(dw_device_field "$KDE_ID" pings_received)"
    [[ -n "$count" ]] && (( count >= 1 ))
  }
  wait_for "deskweave pings_received >= 1" 5 step7_ok

  echo "Step 8: Ping from deskweave to KDE"
  "$CLI_BIN" ping "$KDE_ID"
  sleep 2
  kdeconnect-cli -a --id-only 2>/dev/null | grep -Fxq "$DW_ID"

  echo "Step 9: Restart deskweaved and reconnect with pinned cert"
  "$CLI_BIN" stop
  wait "$DW_PID" || true
  DW_PID=""
  sleep 1
  start_deskweaved
  "$CLI_BIN" connect 127.0.0.1:1716
  step9_ok() {
    kdeconnect-cli -a --id-only 2>/dev/null | grep -Fxq "$DW_ID" &&
      kde_is_paired "$DW_ID" &&
      [[ "$(dw_device_field "$KDE_ID" pair_state)" == "paired" ]] &&
      [[ "$(dw_device_field "$KDE_ID" connected)" == "true" ]]
  }
  wait_for "both sides paired and connected after restart" 10 step9_ok

  echo "Step 10: Unpair from deskweave"
  "$CLI_BIN" unpair "$KDE_ID"
  step10_ok() {
    ! kde_is_paired "$DW_ID"
  }
  wait_for "KDE sees unpaired" 10 step10_ok

  echo "Step 11: deskweave initiates pairing, KDE accepts via D-Bus"
  "$CLI_BIN" pair "$KDE_ID"
  sleep 0.5
  gdbus call --session --dest org.kde.kdeconnect \
    --object-path "/modules/kdeconnect/devices/${DW_ID}" \
    --method org.kde.kdeconnect.device.acceptPairing
  step11_ok() {
    kde_is_paired "$DW_ID" &&
      [[ "$(dw_device_field "$KDE_ID" pair_state)" == "paired" ]]
  }
  wait_for "both sides paired (step 11)" 10 step11_ok

  echo "Step 12: Stopping deskweaved before step 13"
  "$CLI_BIN" stop
  wait "$DW_PID" || true
  DW_PID=""

  echo "Step 13: mDNS-only discovery via Avahi"
  if command -v avahi-daemon >/dev/null 2>&1 && { avahi-daemon -c 2>/dev/null || pgrep -x avahi-daemon >/dev/null 2>&1; }; then
    rm -rf "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
    mkdir -p "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
    chmod 700 "${TMP_ROOT}/dw-rt"
    start_deskweaved
    echo "  DW_ID (fresh)=$DW_ID"
    # PLAN-QUESTION: Plan 02b step 13 checks `kdeconnect-cli -a --id-only`, but as in step 5
    # `kdeconnect-cli -a` only lists paired devices (kdeconnect-kde cli/kdeconnect-cli.cpp).
    # For a fresh unpaired identity discovered via mDNS, check `-l` for reachable and our side connected.
    step13_ok() {
      kdeconnect-cli -l 2>/dev/null | grep "$DW_ID" | grep -qi "reachable" &&
        [[ "$(dw_device_field "$KDE_ID" connected)" == "true" ]]
    }
    wait_for "KDE discovers fresh deskweaved via mDNS/Avahi" 20 step13_ok
    "$CLI_BIN" stop
    wait "$DW_PID" || true
    DW_PID=""
  else
    echo "  skipped step 13: avahi-daemon is not running"
  fi

  echo "Step 14: Clipboard interop with kdeconnectd (separate Xvfb displays)"
  if command -v Xvfb >/dev/null 2>&1 && command -v xclip >/dev/null 2>&1; then
    XVFB_KDE_PID=""
    XVFB_DW_PID=""
    cleanup_step14() {
      local rc=$?
      for p in "$XVFB_DW_PID" "$XVFB_KDE_PID"; do
        if [[ -n "$p" ]] && kill -0 "$p" 2>/dev/null; then
          kill "$p" 2>/dev/null || true
          wait "$p" 2>/dev/null || true
        fi
      done
      if (( rc != 0 )); then
        dump_logs
      fi
      if [[ -n "$DW_PID" ]] && kill -0 "$DW_PID" 2>/dev/null; then
        kill "$DW_PID" 2>/dev/null || true
        wait "$DW_PID" 2>/dev/null || true
      fi
      if [[ -n "$KDE_PID" ]] && kill -0 "$KDE_PID" 2>/dev/null; then
        kill "$KDE_PID" 2>/dev/null || true
        wait "$KDE_PID" 2>/dev/null || true
      fi
      exit "$rc"
    }
    trap cleanup_step14 EXIT

    echo "  Stopping offscreen kdeconnectd and restarting with QT_QPA_PLATFORM=xcb"
    kill "$KDE_PID" 2>/dev/null || true
    wait "$KDE_PID" 2>/dev/null || true
    KDE_PID=""

    Xvfb :93 -screen 0 640x480x24 -nolisten tcp >"${TMP_ROOT}/xvfb-kde.log" 2>&1 &
    XVFB_KDE_PID=$!
    Xvfb :94 -screen 0 640x480x24 -nolisten tcp >"${TMP_ROOT}/xvfb-dw.log" 2>&1 &
    XVFB_DW_PID=$!
    x14_ready() {
      [[ -S /tmp/.X11-unix/X93 && -S /tmp/.X11-unix/X94 ]]
    }
    wait_for "Xvfb :93 and :94 for step 14" 10 x14_ready

    env -u WAYLAND_DISPLAY QT_QPA_PLATFORM=xcb DISPLAY=:93 "$KDE_BIN" >>"$KDE_LOG" 2>&1 &
    KDE_PID=$!
    wait_for "org.kde.kdeconnect D-Bus name (xcb)" 10 kde_bus_ready
    wait_for "kdeconnect-cli --my-id (xcb)" 10 get_kde_id

    rm -rf "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
    mkdir -p "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
    chmod 700 "${TMP_ROOT}/dw-rt"
    printf "{\"mdns\":false}\n" > "${TMP_ROOT}/dw-cfg/config.json"

    export DISPLAY=:94
    unset WAYLAND_DISPLAY || true
    start_deskweaved
    echo "  DW_ID (step 14)=$DW_ID"

    "$CLI_BIN" connect 127.0.0.1:1716
    step14_connected() {
      kdeconnect-cli -l 2>/dev/null | grep "$DW_ID" | grep -qi "reachable" &&
        [[ "$(dw_device_field "$KDE_ID" connected)" == "true" ]]
    }
    wait_for "step 14 both connected" 10 step14_connected

    "$CLI_BIN" pair "$KDE_ID"
    sleep 0.5
    gdbus call --session --dest org.kde.kdeconnect \
      --object-path "/modules/kdeconnect/devices/${DW_ID}" \
      --method org.kde.kdeconnect.device.acceptPairing
    step14_paired() {
      kde_is_paired "$DW_ID" &&
        [[ "$(dw_device_field "$KDE_ID" pair_state)" == "paired" ]]
    }
    wait_for "step 14 both paired" 10 step14_paired
    # A change ends the link. kdeconnectd takes no other one right away.
    allow() {
      "$CLI_BIN" allow "$KDE_ID" "$@"
      sleep 1.5
      "$CLI_BIN" connect 127.0.0.1:1716
      wait_for "the link after allowing: $*" 10 step14_connected
      sleep 0.5
    }
    allow clipboard
    clip_out="$("$CLI_BIN" clipboard)"
    echo "  deskweave clipboard: $clip_out"
    grep -q "sync on, images on, .*backend x11" <<<"$clip_out"

    # KDE -> Deskweave
    KDE_TEXT="from-kde-to-deskweave-14"
    printf "%s" "$KDE_TEXT" | env -u WAYLAND_DISPLAY DISPLAY=:93 xclip -selection clipboard >/dev/null 2>&1
    step14_k2d() {
      [[ "$(env -u WAYLAND_DISPLAY DISPLAY=:94 xclip -o -selection clipboard 2>/dev/null || true)" == "$KDE_TEXT" ]]
    }
    wait_for "Deskweave receives clipboard from kdeconnectd" 10 step14_k2d

    # Deskweave -> KDE
    DW_TEXT="from-deskweave-to-kde-14"
    printf "%s" "$DW_TEXT" | env -u WAYLAND_DISPLAY DISPLAY=:94 xclip -selection clipboard >/dev/null 2>&1
    step14_d2k() {
      [[ "$(env -u WAYLAND_DISPLAY DISPLAY=:93 xclip -o -selection clipboard 2>/dev/null || true)" == "$DW_TEXT" ]]
    }
    wait_for "kdeconnectd receives clipboard from Deskweave" 10 step14_d2k

    echo "Step 15: Clipboard image interop with kdeconnectd"
    FIXTURE="${REPO_ROOT}/crates/deskweave/tests/fixtures/tiny.png"

    # KDE -> Deskweave: copy tiny.png on KDE display (:93).
    # kdeconnectd re-encodes the QImage with QImage::save(..., "PNG", 100) (clipboardplugin.cpp),
    # so the wire bytes differ from the 98-byte fixture even though the image pixels are identical.
    # Verify PNG signature, dimensions, and decoded RGB pixels match tiny.png exactly.
    env -u WAYLAND_DISPLAY DISPLAY=:93 xclip -selection clipboard -t image/png -i "$FIXTURE" >/dev/null 2>&1
    PNG_GOT="${TMP_ROOT}/k2d.png"
    png_pixels_match() {
      python3 -c "
import struct, sys, zlib
def decode_rgb(data):
    assert data[:8] == b\"\x89PNG\r\n\x1a\n\", \"bad signature\"
    pos, idat, w, h, ct = 8, bytearray(), 0, 0, 0
    while pos < len(data):
        length = struct.unpack(\">I\", data[pos:pos+4])[0]
        ctype = data[pos+4:pos+8]
        cdata = data[pos+8:pos+8+length]
        pos += 12 + length
        if ctype == b\"IHDR\":
            w, h, bd, ct = struct.unpack(\">IIBB\", cdata[:10])
            assert bd == 8 and ct in (2, 6), f\"unsupported bd={bd} ct={ct}\"
        elif ctype == b\"IDAT\":
            idat.extend(cdata)
        elif ctype == b\"IEND\":
            break
    bpp = 3 if ct == 2 else 4
    stride = w * bpp
    raw = zlib.decompress(bytes(idat))
    rows, prev = [], bytearray(stride)
    off = 0
    for _ in range(h):
        flt = raw[off]; off += 1
        row = bytearray(raw[off:off+stride]); off += stride
        if flt == 1:
            for i in range(bpp, stride): row[i] = (row[i] + row[i-bpp]) & 0xff
        elif flt == 2:
            for i in range(stride): row[i] = (row[i] + prev[i]) & 0xff
        elif flt == 3:
            for i in range(stride):
                a = row[i-bpp] if i >= bpp else 0
                row[i] = (row[i] + ((a + prev[i]) >> 1)) & 0xff
        elif flt == 4:
            for i in range(stride):
                a = row[i-bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i-bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p-a), abs(p-b), abs(p-c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xff
        else:
            assert flt == 0, f\"bad filter {flt}\"
        prev = row
        rows.extend((row[i], row[i+1], row[i+2]) for i in range(0, stride, bpp))
    return (w, h, rows)
a = decode_rgb(open(sys.argv[1], \"rb\").read())
b = decode_rgb(open(sys.argv[2], \"rb\").read())
assert a == b, f\"pixel mismatch: {a[:2]} vs {b[:2]}\"
" "$1" "$2" >/dev/null 2>&1
    }
    step15_k2d() {
      env -u WAYLAND_DISPLAY DISPLAY=:94 xclip -o -selection clipboard -t image/png >"$PNG_GOT" 2>/dev/null || return 1
      [[ -s "$PNG_GOT" ]] || return 1
      png_pixels_match "$FIXTURE" "$PNG_GOT"
    }
    wait_for "Deskweave receives PNG image from kdeconnectd" 10 step15_k2d

    # Deskweave -> KDE: copy modified tiny.png (different SHA-256 to avoid loop guard) on our display (:94),
    # expect KDE display (:93) to offer a file:// URI ending in .png with the exact same bytes.
    FIXTURE_D2K="${TMP_ROOT}/tiny-d2k.png"
    cp "$FIXTURE" "$FIXTURE_D2K"
    printf "Z" >> "$FIXTURE_D2K"
    sleep 2  # as wide and high as the image that just came: not sent back before that
    FIXTURE_D2K_HASH="$(sha256sum "$FIXTURE_D2K" | awk "{print \$1}")"
    env -u WAYLAND_DISPLAY DISPLAY=:94 xclip -selection clipboard -t image/png -i "$FIXTURE_D2K" >/dev/null 2>&1
    step15_d2k() {
      local uri path h
      uri="$(env -u WAYLAND_DISPLAY DISPLAY=:93 xclip -o -selection clipboard -t text/uri-list 2>/dev/null | tr -d "\r" | head -n 1 || true)"
      [[ "$uri" == file://* ]] || return 1
      [[ "${uri,,}" == *.png ]] || return 1
      path="${uri#file://}"
      path="$(python3 -c "import sys, urllib.parse; print(urllib.parse.unquote(sys.argv[1]))" "$path")"
      [[ -f "$path" ]] || return 1
      h="$(sha256sum "$path" | awk "{print \$1}")"
      [[ "$h" == "$FIXTURE_D2K_HASH" ]]
    }
    wait_for "kdeconnectd receives PNG file URL from Deskweave" 10 step15_d2k

    # Verify no .png filename leaked into deskweaved logs.
    if grep -qE "\.png|\.PNG" "$DW_LOG"; then
      echo "error: image filename leaked into deskweaved logs" >&2
      exit 1
    fi

    echo "Step 16: KDE Connect shares files, a link and a text with Deskweave"
    allow files-receive
    # The empty file is the last one: kdeconnectd 25.12 sends nothing after it.
    head -c 3000000 /dev/urandom > "${TMP_ROOT}/share one.bin"
    echo "second" > "${TMP_ROOT}/share-two.txt"
    : > "${TMP_ROOT}/share-empty.txt"
    # All in one call, so in one job: a file that kdeconnectd gets just when a job ends is never offered.
    kdeconnect-cli -d "$DW_ID" --share "${TMP_ROOT}/share one.bin" \
      "${TMP_ROOT}/share-two.txt" "${TMP_ROOT}/share-empty.txt"
    step16_files() {
      local name
      for name in "share one.bin" share-two.txt share-empty.txt; do
        cmp -s "${TMP_ROOT}/${name}" "${HOME}/Downloads/${name}" || return 1
      done
    }
    wait_for "Deskweave receives three files" 15 step16_files
    kdeconnect-cli -d "$DW_ID" --share "https://example.org/interop"
    step16_link() { "$CLI_BIN" files | grep -qF "https://example.org/interop"; }
    wait_for "Deskweave receives a link" 10 step16_link
    kdeconnect-cli -d "$DW_ID" --share-text "interop text"
    step16_text() { [[ "$("$CLI_BIN" files text)" == "interop text" ]]; }
    wait_for "Deskweave receives a text" 10 step16_text
    "$CLI_BIN" files

    echo "Step 17: Deskweave sends three files to KDE Connect"
    allow files-send
    head -c 3000000 /dev/urandom > "${TMP_ROOT}/sent one.bin"
    echo "second" > "${TMP_ROOT}/sent-two.txt"
    : > "${TMP_ROOT}/sent-empty.txt"
    "$CLI_BIN" send "$KDE_ID" "${TMP_ROOT}/sent one.bin" "${TMP_ROOT}/sent-empty.txt" \
      "${TMP_ROOT}/sent-two.txt"
    step17_files() {
      local name
      for name in "sent one.bin" sent-empty.txt sent-two.txt; do
        cmp -s "${TMP_ROOT}/${name}" "${HOME}/Downloads/${name}" || return 1
      done
    }
    wait_for "KDE Connect receives three files" 15 step17_files
    if grep -q "share.one\|share-two\|sent.one\|sent-two\|example.org\|interop text" "$DW_LOG"; then
      echo "error: a shared name, link or text leaked into deskweaved logs" >&2
      exit 1
    fi

    echo "Step 18: KDE Connect sends a notification of its desktop to Deskweave"
    allow notifications
    gdbus call --session --dest org.kde.kdeconnect \
      --object-path "/modules/kdeconnect/devices/${DW_ID}" \
      --method org.kde.kdeconnect.device.setPluginEnabled kdeconnect_sendnotifications true
    step18_ok() {
      # kdeconnectd listens to the bus: the call counts, also when no desktop answers it.
      gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify interop-app "uint32 0" "" \
        "interop title" "interop body" "@as []" "@a{sv} {}" "int32 -1" >/dev/null 2>&1 || true
      sleep 0.3
      "$CLI_BIN" notifications | grep -qF "interop-app: interop title"
    }
    wait_for "Deskweave lists the notification" 15 step18_ok
    "$CLI_BIN" notifications
    if grep -q "interop.title\|interop.body\|interop-app" "$DW_LOG"; then
      echo "error: a notification leaked into deskweaved logs" >&2
      exit 1
    fi

    "$CLI_BIN" stop
    wait "$DW_PID" || true
    DW_PID=""
    kill "$KDE_PID" 2>/dev/null || true
    wait "$KDE_PID" 2>/dev/null || true
    KDE_PID=""
    kill "$XVFB_DW_PID" "$XVFB_KDE_PID" 2>/dev/null || true
    wait "$XVFB_DW_PID" "$XVFB_KDE_PID" 2>/dev/null || true
    XVFB_DW_PID=""
    XVFB_KDE_PID=""
  else
    echo "  skipped step 14: Xvfb or xclip not installed"
    echo "Stopping kdeconnectd"
    kill "$KDE_PID" 2>/dev/null || true
    wait "$KDE_PID" 2>/dev/null || true
    KDE_PID=""
  fi

  echo "Interop test passed"
'
