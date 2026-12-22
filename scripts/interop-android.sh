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

for tool in adb curl sha256sum python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: required tool not found: ${tool}" >&2
    exit 1
  fi
done

APK_URL="https://f-droid.org/repo/org.kde.kdeconnect_tp_13706.apk"
APK_SHA256="a92205901130f86ca66aaad1d01efe410f2b866282125a560ae2ea224c05df54"
KDE_PKG="org.kde.kdeconnect_tp"

ARTIFACT_DIR="/tmp/dw-android-artifacts"
mkdir -p "$ARTIFACT_DIR"
rm -f "${ARTIFACT_DIR}"/ui-*.xml "${ARTIFACT_DIR}/deskweaved.log" "${ARTIFACT_DIR}/logcat.txt"

TMP_ROOT="$(mktemp -d /tmp/dw-android-interop.XXXXXX)"
mkdir -p "${TMP_ROOT}/home" "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data" "${TMP_ROOT}/dw-rt"
chmod 700 "${TMP_ROOT}/xdg" "${TMP_ROOT}/dw-rt" "${TMP_ROOT}/dw-cfg" "${TMP_ROOT}/dw-data"

export HOME="${TMP_ROOT}/home"
export XDG_RUNTIME_DIR="${TMP_ROOT}/xdg"
export DESKWEAVE_CONFIG_DIR="${TMP_ROOT}/dw-cfg"
export DESKWEAVE_DATA_DIR="${TMP_ROOT}/dw-data"
export DESKWEAVE_RUNTIME_DIR="${TMP_ROOT}/dw-rt"
export DESKWEAVE_TCP_PORT=1716
export DESKWEAVE_UDP_PORT=0
export DESKWEAVE_DISCOVERY_TARGETS=""
export DESKWEAVE_LOG="deskweave=debug"

DW_LOG="${TMP_ROOT}/deskweaved.log"
DW_PID=""
DW_ID=""
DW_NAME=""
UI_DUMP_NUM=0
LAST_UI_XML=""

dump_logs() {
  echo "=== Saving artifacts to ${ARTIFACT_DIR} ===" >&2
  if [[ -f "$DW_LOG" ]]; then
    cp "$DW_LOG" "${ARTIFACT_DIR}/deskweaved.log" || true
  fi
  adb logcat -d > "${ARTIFACT_DIR}/logcat.txt" 2>/dev/null || true

  echo "=== Last 200 lines of deskweaved.log ===" >&2
  if [[ -f "$DW_LOG" ]]; then
    tail -n 200 "$DW_LOG" >&2 || true
  else
    echo "(no daemon log)" >&2
  fi

  echo "=== Last 200 lines of adb logcat -d | grep -i kdeconnect ===" >&2
  if [[ -f "${ARTIFACT_DIR}/logcat.txt" ]]; then
    grep -i kdeconnect "${ARTIFACT_DIR}/logcat.txt" | tail -n 200 >&2 || true
  else
    echo "(no logcat)" >&2
  fi

  echo "=== Saved UI dumps: ${UI_DUMP_NUM} ===" >&2
  ls -la "${ARTIFACT_DIR}" >&2 || true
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
  adb forward --remove tcp:17160 >/dev/null 2>&1 || true
  adb forward --remove tcp:1739 >/dev/null 2>&1 || true
  adb reverse --remove tcp:1739 >/dev/null 2>&1 || true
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
    sleep 0.5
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

dw_find_connected_phone() {
  "$CLI_BIN" devices --json | python3 -c '
import json, sys
arr = json.load(sys.stdin)
for d in arr:
    if d.get("type") == "phone" and d.get("connected") is True and d.get("id"):
        print(d["id"])
        sys.exit(0)
sys.exit(1)
' 2>/dev/null || true
}

dw_device_name() {
  "$CLI_BIN" status --json | python3 -c '
import json, sys
print(json.load(sys.stdin).get("device_name", ""))
'
}

regex_escape() {
  python3 -c 'import re, sys; print(re.escape(sys.argv[1]))' "$1"
}

dump_ui() {
  UI_DUMP_NUM=$(( UI_DUMP_NUM + 1 ))
  local dest
  dest="$(printf "%s/ui-%03d.xml" "$ARTIFACT_DIR" "$UI_DUMP_NUM")"
  LAST_UI_XML=""
  adb shell rm -f /sdcard/ui.xml >/dev/null 2>&1 || true
  if ! adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; then
    return 1
  fi
  if ! adb pull /sdcard/ui.xml "$dest" >/dev/null 2>&1; then
    return 1
  fi
  if [[ ! -s "$dest" ]]; then
    return 1
  fi
  LAST_UI_XML="$dest"
  return 0
}

print_ui_summary() {
  local xml_path="$1"
  python3 -c '
import sys, xml.etree.ElementTree as ET
try:
    root = ET.parse(sys.argv[1]).getroot()
except Exception as e:
    print(f"    (ui parse error: {e})")
    sys.exit(0)
pkgs = sorted({n.attrib.get("package", "") for n in root.iter("node") if n.attrib.get("package")})
items = []
seen = set()
for n in root.iter("node"):
    for attr in ("text", "content-desc"):
        val = (n.attrib.get(attr) or "").strip()
        if val and val not in seen:
            seen.add(val)
            items.append(val.replace("\n", " "))
print(f"    packages={pkgs} items={items[:20]}")
' "$xml_path"
}

find_node_center() {
  local xml_path="$1" pattern="$2"
  python3 -c '
import re, sys, xml.etree.ElementTree as ET
xml_path, pattern = sys.argv[1], sys.argv[2]
rx = re.compile(pattern, re.IGNORECASE)
bounds_rx = re.compile(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]")
root = ET.parse(xml_path).getroot()
for n in root.iter("node"):
    text = n.attrib.get("text", "")
    desc = n.attrib.get("content-desc", "")
    if (text and rx.search(text)) or (desc and rx.search(desc)):
        m = bounds_rx.fullmatch(n.attrib.get("bounds", ""))
        if m:
            x1, y1, x2, y2 = map(int, m.groups())
            if x2 > x1 and y2 > y1:
                print(f"{(x1 + x2) // 2} {(y1 + y2) // 2}")
                sys.exit(0)
sys.exit(1)
' "$xml_path" "$pattern" 2>/dev/null
}

ui_has_pkg() {
  local xml_path="$1" pkg="$2"
  python3 -c '
import sys, xml.etree.ElementTree as ET
xml_path, pkg = sys.argv[1], sys.argv[2]
root = ET.parse(xml_path).getroot()
for n in root.iter("node"):
    if n.attrib.get("package") == pkg:
        sys.exit(0)
sys.exit(1)
' "$xml_path" "$pkg" 2>/dev/null
}

has_text() {
  local pattern="$1"
  if ! dump_ui; then
    return 1
  fi
  find_node_center "$LAST_UI_XML" "$pattern" >/dev/null
}

wait_text() {
  local pattern="$1"
  local attempt
  for (( attempt = 1; attempt <= 10; attempt++ )); do
    if has_text "$pattern"; then
      return 0
    fi
    sleep 1
  done
  echo "error: wait_text failed for regex: ${pattern}" >&2
  return 1
}

tap_text() {
  local pattern="$1"
  local attempt coords x y
  for (( attempt = 1; attempt <= 10; attempt++ )); do
    if dump_ui; then
      if coords="$(find_node_center "$LAST_UI_XML" "$pattern")"; then
        read -r x y <<< "$coords"
        adb shell input tap "$x" "$y"
        return 0
      fi
    fi
    sleep 1
  done
  echo "error: tap_text failed for regex: ${pattern}" >&2
  return 1
}

# Step 1: Start deskweaved
echo "Step 1: Starting deskweaved (mdns off, icon off, UDP off, TCP 1716, DESKWEAVE_LOG=deskweave=debug)"
printf '{"mdns": false, "icon": false}\n' > "${DESKWEAVE_CONFIG_DIR}/config.json"
chmod 600 "${DESKWEAVE_CONFIG_DIR}/config.json"
start_deskweaved
DW_NAME="$(dw_device_name)"
if [[ -z "$DW_NAME" ]]; then
  echo "error: empty device_name from deskweave status --json" >&2
  exit 1
fi
DW_NAME_RE="^$(regex_escape "$DW_NAME")$"
echo "  DW_ID=${DW_ID}"
echo "  DW_NAME_LEN=${#DW_NAME}"

# Step 2: Download, verify, install and launch KDE Connect Android APK
echo "Step 2: Downloading and verifying pinned KDE Connect Android APK"
APK_PATH="${TMP_ROOT}/org.kde.kdeconnect_tp_13706.apk"
curl -fsSL --retry 3 --retry-delay 2 -o "$APK_PATH" "$APK_URL"
ACTUAL_SHA="$(sha256sum "$APK_PATH" | awk '{print $1}')"
if [[ "$ACTUAL_SHA" != "$APK_SHA256" ]]; then
  echo "error: APK SHA-256 mismatch: expected ${APK_SHA256}, got ${ACTUAL_SHA}" >&2
  exit 1
fi
echo "  APK SHA-256 verified: ${ACTUAL_SHA}"

echo "  Installing APK and granting POST_NOTIFICATIONS"
adb install -r "$APK_PATH"
adb shell pm grant "$KDE_PKG" android.permission.POST_NOTIFICATIONS
# Before the phone connects: the app looks for this permission when a link begins.
adb shell cmd notification allow_listener \
  "${KDE_PKG}/org.kde.kdeconnect.plugins.notifications.NotificationReceiver"

echo "  Launching ${KDE_PKG}"
adb logcat -c || true
adb shell monkey -p "$KDE_PKG" -c android.intent.category.LAUNCHER 1

app_window_ready() {
  if ! dump_ui; then
    return 1
  fi
  ui_has_pkg "$LAST_UI_XML" "$KDE_PKG"
}
wait_for "KDE Connect UI window" 30 app_window_ready

echo "  Dismissing first-run screens (if any)"
FIRST_RUN_RE='^(Continue|OK|Allow|Next|Skip|Got it)$'
taps=0
dump_failures=0
while (( taps < 10 )); do
  if ! dump_ui; then
    dump_failures=$(( dump_failures + 1 ))
    if (( dump_failures >= 10 )); then
      echo "error: failed to dump UI 10 consecutive times during first-run dismissal" >&2
      exit 1
    fi
    sleep 1
    continue
  fi
  dump_failures=0
  echo "  First-run check #${taps} (dump ${UI_DUMP_NUM}):"
  print_ui_summary "$LAST_UI_XML"
  if coords="$(find_node_center "$LAST_UI_XML" "$FIRST_RUN_RE")"; then
    read -r x y <<< "$coords"
    echo "    Tapping button matching ${FIRST_RUN_RE} at (${x}, ${y})"
    adb shell input tap "$x" "$y"
    taps=$(( taps + 1 ))
    sleep 1
  else
    break
  fi
done
echo "  First-run taps performed: ${taps}"

# Step 3: Port forward and connect
echo "Step 3: Forwarding tcp:17160 -> tcp:1716 and connecting"
adb forward tcp:17160 tcp:1716
"$CLI_BIN" connect 127.0.0.1:17160 || true # a slow phone answers later, and we wait for it

PHONE_ID=""
step3_phone_ok() {
  PHONE_ID="$(dw_find_connected_phone)"
  [[ -n "$PHONE_ID" ]]
}
wait_for "connected phone in deskweave devices --json" 20 step3_phone_ok
echo "  PHONE_ID=${PHONE_ID}"

echo "  Waiting for our device name to appear in KDE Connect app"
wait_text "$DW_NAME_RE"

open_device_page_if_needed() {
  if has_text '^KDE Connect Devices$'; then
    tap_text "$DW_NAME_RE"
  fi
}

has_send_ping_in_device_or_menu() {
  if has_text '^send ping$'; then
    return 0
  fi
  if has_text '^More options$'; then
    tap_text '^More options$'
    sleep 0.5
    if dump_ui; then
      echo "  More options menu (dump ${UI_DUMP_NUM}):"
      print_ui_summary "$LAST_UI_XML"
      if find_node_center "$LAST_UI_XML" '^send ping$' >/dev/null; then
        return 0
      fi
    fi
  fi
  return 1
}

# Step 4: We ask, the phone accepts
echo "Step 4: Deskweave initiates pairing, phone accepts"
"$CLI_BIN" pair "$PHONE_ID"
step4_req_ok() {
  [[ "$(dw_device_field "$PHONE_ID" pair_state)" == "requested" ]]
}
wait_for "deskweave sees pair_state=requested" 10 step4_req_ok

echo "  Opening notification shade to accept pairing"
adb shell cmd statusbar expand-notifications
if tap_text '^accept$'; then
  echo "  Accepted pairing from notification shade"
  adb shell cmd statusbar collapse || true
  sleep 1
  open_device_page_if_needed
else
  echo "  No Accept notification found within retries; opening device page in app"
  adb shell cmd statusbar collapse || true
  tap_text "$DW_NAME_RE"
  tap_text '^accept$'
fi

step4_paired_ok() {
  [[ "$(dw_device_field "$PHONE_ID" pair_state)" == "paired" ]]
}
wait_for "deskweave sees pair_state=paired" 10 step4_paired_ok
if dump_ui; then
  echo "  Device page after pairing (dump ${UI_DUMP_NUM}):"
  print_ui_summary "$LAST_UI_XML"
fi
echo "  Verifying paired device page shows Send ping (directly or under More options)"
wait_for "Send ping action available" 15 has_send_ping_in_device_or_menu

# Step 5: Ping phone -> us
echo "Step 5: Sending ping from phone to deskweave"
if ! tap_text '^send ping$'; then
  echo "error: failed to tap Send ping" >&2
  exit 1
fi
step5_ok() {
  local count
  count="$(dw_device_field "$PHONE_ID" pings_received)"
  [[ -n "$count" ]] && (( count >= 1 ))
}
wait_for "deskweave pings_received >= 1" 5 step5_ok

# Step 6: Ping us -> phone
echo "Step 6: Sending ping from deskweave to phone"
"$CLI_BIN" ping "$PHONE_ID"
step6_ok() {
  adb shell dumpsys notification --noredact 2>/dev/null | grep -qi "ping"
}
wait_for "Android notification containing Ping" 5 step6_ok

# Step 7: Restart deskweaved and reconnect
echo "Step 7: Restarting deskweaved and reconnecting"
"$CLI_BIN" stop
wait "$DW_PID" || true
DW_PID=""
start_deskweaved
sleep 1
"$CLI_BIN" connect 127.0.0.1:17160 || true
step7_ok() {
  [[ "$(dw_device_field "$PHONE_ID" pair_state)" == "paired" ]] &&
    [[ "$(dw_device_field "$PHONE_ID" connected)" == "true" ]]
}
wait_for "phone paired and connected after restart" 20 step7_ok
if has_text '^accept$'; then
  echo "error: unexpected pairing request shown after restart" >&2
  exit 1
fi

# Step 8: Unpair from our side
echo "Step 8: Unpairing from deskweave"
"$CLI_BIN" unpair "$PHONE_ID"
step8_ok() {
  ! has_text '^send ping$' && has_text '^(request pairing|pair)$'
}
wait_for "app shows unpaired (no Send ping, offers pairing)" 10 step8_ok
if dump_ui; then
  echo "  Device page after unpair (dump ${UI_DUMP_NUM}):"
  print_ui_summary "$LAST_UI_XML"
fi

# Step 9: The phone asks, we accept
echo "Step 9: Phone initiates pairing, deskweave accepts"
tap_text '^(request pairing|pair)$'
step9_req_ok() {
  local state code
  state="$(dw_device_field "$PHONE_ID" pair_state)"
  code="$(dw_device_field "$PHONE_ID" verification)"
  [[ "$state" == "requested_by_peer" ]] && (( ${#code} == 8 ))
}
wait_for "deskweave sees requested_by_peer with 8-char code" 10 step9_req_ok
"$CLI_BIN" accept "$PHONE_ID"
step9_ok() {
  [[ "$(dw_device_field "$PHONE_ID" pair_state)" == "paired" ]]
}
wait_for "deskweave sees pair_state=paired (step 9)" 10 step9_ok
wait_for "Send ping action available (step 9)" 15 has_send_ping_in_device_or_menu

# Step 10: The phone shares a text and a file
echo "Step 10: Phone shares a text and a file with deskweave"
# A change ends the link. A phone takes no other one within a second.
allow() {
  "$CLI_BIN" allow "$PHONE_ID" "$@"
  sleep 2
  "$CLI_BIN" connect 127.0.0.1:17160 || true
  wait_for "the link after allowing: $*" 20 step7_ok
}
allow files-receive
adb forward tcp:1739 tcp:1739  # the app offers a file on its first free port from here
SHARE="$(adb shell cmd package query-activities --brief -a android.intent.action.SEND \
  -t text/plain "$KDE_PKG" | tr -d ' \r' | grep -m1 -i "^${KDE_PKG}/.*share")"
echo "  Sharing through ${SHARE}"
share() {
  adb shell am start -a android.intent.action.SEND -n "$SHARE" --es deviceId "$DW_ID" "$@"
}
share -t text/plain --es android.intent.extra.TEXT interop-text
step10_text() { [[ "$("$CLI_BIN" files text)" == "interop-text" ]]; }
wait_for "deskweave receives the text" 15 step10_text
head -c 2000000 /dev/urandom > "${TMP_ROOT}/from-phone.bin"
PHONE_DIR=/data/local/tmp  # every app may read this folder without a permission
adb push "${TMP_ROOT}/from-phone.bin" "${PHONE_DIR}/from-phone.bin" >/dev/null
adb shell chmod 644 "${PHONE_DIR}/from-phone.bin"
share -t application/octet-stream \
  --eu android.intent.extra.STREAM "file://${PHONE_DIR}/from-phone.bin"
step10_file() { cmp -s "${TMP_ROOT}/from-phone.bin" "${HOME}/Downloads/from-phone.bin"; }
if ! wait_for "deskweave receives the file" 20 step10_file; then
  "$CLI_BIN" files >&2
  exit 1
fi
"$CLI_BIN" files

# Step 11: Deskweave sends files to the phone
echo "Step 11: deskweave sends three files to the phone"
allow files-send
adb forward --remove tcp:1739  # deskweaved listens there now, and the phone connects to it
adb reverse tcp:1739 tcp:1739
adb shell "rm -f /sdcard/Download/to-phone-*"  # of an earlier run: the app would rename the new ones
head -c 2000000 /dev/urandom > "${TMP_ROOT}/to-phone-1.bin"
: > "${TMP_ROOT}/to-phone-2.txt"
echo "third" > "${TMP_ROOT}/to-phone-3.txt"
"$CLI_BIN" send "$PHONE_ID" "${TMP_ROOT}/to-phone-1.bin" "${TMP_ROOT}/to-phone-2.txt" \
  "${TMP_ROOT}/to-phone-3.txt"
step11_files() {
  local name
  for name in to-phone-1.bin to-phone-2.txt to-phone-3.txt; do
    adb exec-out cat "/sdcard/Download/${name}" 2>/dev/null \
      | cmp -s - "${TMP_ROOT}/${name}" || return 1
  done
}
if ! wait_for "the phone receives three files" 20 step11_files; then
  adb shell ls -l /sdcard/Download >&2
  exit 1
fi

# Step 12: A notification of the phone
echo "Step 12: Listing and dismissing a notification of the phone"
allow notifications
adb shell cmd notification post -t interop-title interop-tag interop-body
step12_number() { "$CLI_BIN" notifications | sed -n 's/^\([0-9]*\) .*: interop-title$/\1/p'; }
step12_listed() { [[ -n "$(step12_number)" ]]; }
if ! wait_for "deskweave lists the notification" 15 step12_listed; then
  "$CLI_BIN" notifications >&2
  exit 1
fi
"$CLI_BIN" notifications
step12_on_phone() { [[ "$(adb shell cmd notification list)" == *interop-tag* ]]; }
step12_on_phone || { echo "error: the phone does not show its notification" >&2; exit 1; }
"$CLI_BIN" notifications dismiss "$(step12_number)" >/dev/null
step12_gone() {
  local list
  list=$(adb shell cmd notification list) && [[ "$list" != *interop-tag* ]]
}
wait_for "the notification is gone on the phone" 10 step12_gone
if grep -q "interop-title\|interop-body\|interop-tag" "$DW_LOG"; then
  echo "error: a notification leaked into deskweaved logs" >&2
  exit 1
fi

# Step 13: Stop daemon
echo "Step 13: Stopping deskweaved"
"$CLI_BIN" stop
wait "$DW_PID" || true
DW_PID=""

echo "Android interop test passed"
