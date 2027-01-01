#!/usr/bin/env bash
# Measures the release binaries against the budgets (docs/architecture.md section 9).
# Every daemon runs and idles at the same time, so the whole check takes about 45 s. `idle` runs exactly as people
# have it. The others may not find each other: they do not search by mDNS and do not listen for announcements. So
# their rows do not contain what that needs, and their limit is lower.
# Runs with the bash 3.2 of macOS.
set -euo pipefail

# minimal: a build without any feature: only the idle daemon, and tighter limits.
# window: only the window with the daemon beside it, from the profile `window`. On Linux for the sending also
# the one with made-up devices (crates/deskweave-ui/examples/look.rs). Its limit for the size also finds what
# an update can bring back: 3 MB of word lists, and 0.9 MB that read pictures (the two README.md in vendor/).
KIND="${2:-}"
if [[ $# -lt 1 || $# -gt 2 || ! "${KIND:-minimal}" =~ ^(minimal|window)$ ]]; then
  echo "Usage: $0 <target-dir> [minimal|window]" >&2
  exit 2
fi

DAEMON_BIN="${1%/}/deskweaved"
CLI_BIN="${1%/}/deskweave"
ICON_BIN="${1%/}/deskweave-icon"  # only for a Mac
WINDOW_BIN="${1%/}/deskweave-ui"
LOOK_BIN="${1%/}/examples/look"
MEDIA_BIN="${1%/}/deskweave-media"  # not in a release yet, so it lies only beside the smallest one
BINS=("$DAEMON_BIN" "$CLI_BIN")
if [[ "$(uname -s)" == "Darwin" ]]; then BINS+=("$ICON_BIN"); fi
if [[ "$KIND" == "window" ]]; then BINS=("$DAEMON_BIN" "$WINDOW_BIN"); fi
if [[ "$KIND" == "minimal" ]]; then BINS+=("$MEDIA_BIN"); fi
for bin in "${BINS[@]}" $([[ "$KIND" != "window" || "$(uname -s)" != "Linux" ]] || echo "$LOOK_BIN"); do
  [[ -x "$bin" ]] || { echo "error: missing executable ${bin}" >&2; exit 1; }
done
python3 "$(dirname "$0")/shipped.py" "${BINS[@]}"

OS="$(uname -s)"
ARCH="$(uname -m)"

MAX_CLI_BYTES=458752
MAX_CPU_MS=20
if [[ "$OS" == "Linux" ]]; then
  # Linux links the libraries for the desktop's portals and for Wayland input, macOS does not.
  # 4354048 until plan 23b: one computer chooses for both. With room for 23e.
  MAX_DAEMON_BYTES=4390912
  # Total RSS is mostly the program file itself, which the system can drop at any time, and swings by
  # several 100 KiB from run to run (at most 6668 in 47 runs of CI): a backstop. What the
  # daemon allocates itself (RssAnon) is the strict, repeatable limit.
  MAX_RSS_KIB=7168
  MAX_ANON_KIB=768
  # What finding others needs, measured: so much less for all but `idle`.
  SEARCH_RSS_KIB=32
  SEARCH_ANON_KIB=8
  if [[ -n "$KIND" ]]; then
    # 2117632 until plan 23a: the number is checked with a PAKE, which needs the arithmetic of a curve.
    MAX_DAEMON_BYTES=2150400
    MAX_RSS_KIB=4608
    MAX_ANON_KIB=384
  fi
elif [[ "$OS" == "Darwin" ]]; then
  # 2617344 until plan 23a, 2650112 until plan 23b, for the same reasons.
  MAX_DAEMON_BYTES=2658304
  MAX_RSS_KIB=6144
  SEARCH_RSS_KIB=72
  # The icon in the menu bar needs the part of macOS for menus: 4.5 to 5 MB of its own (footprint), the rest is shared.
  MAX_ICON_BYTES=360448
  MAX_ICON_OWN_KIB=5632
  MAX_ICON_RSS_KIB=24576
  MAX_ICON_CPU_MS=30
  # 5505024 until the app had its own buttons to minimize and to maximize, which made it 21 KB larger.
  MAX_WINDOW_BYTES=5529600
  MAX_WINDOW_OWN_KIB=17408
  if [[ "$ARCH" == "arm64" ]]; then
    # Limits of its own, about 10 % above what was measured: macOS gives memory in larger pieces here, needs more for
    # itself, and keeps old pictures of the app. A program grows by 16 KiB at once, so each size has room for one such
    # step. The limits of Intel are not raised for it (docs/plan/18b-mac-icon.md, "With Apple silicon").
    MAX_DAEMON_BYTES=2310144
    MAX_DAEMON_OWN_KIB=2560
    MAX_ICON_BYTES=376832
    MAX_ICON_OWN_KIB=7680
    MAX_ICON_RSS_KIB=45056
    # 5029888 until those buttons: one step of 16 KiB more.
    MAX_WINDOW_BYTES=5046272
    MAX_WINDOW_OWN_KIB=33792
  fi
else
  echo "error: unsupported OS: ${OS}" >&2
  exit 1
fi

TMP="$(mktemp -d /tmp/dwb.XXXXXX)"
XVFB_PID=""
HOLD_PID=""
DAEMONS=""  # names of the running ones; the files of each are in $TMP/<name>/

pid_of() { cat "${TMP}/$1/pid"; }

cleanup() {
  local name
  for name in $DAEMONS; do kill "$(pid_of "$name")" 2>/dev/null || true; done
  if [[ -n "$XVFB_PID" ]]; then kill "$XVFB_PID" 2>/dev/null || true; fi
  if [[ -n "$HOLD_PID" ]]; then kill "$HOLD_PID" 2>/dev/null || true; fi
  wait 2>/dev/null || true
  rm -rf "$TMP"
}
on_error() {
  echo "budget.sh: failed at line $1: $2 (daemon: ${name:-none})" >&2
  local log
  for log in "$TMP"/*/log; do
    [[ -s "$log" ]] && { echo "--- last 60 lines of $log ---" >&2; tail -n 60 "$log" >&2; }
  done
}
trap 'on_error $LINENO "$BASH_COMMAND"' ERR
trap cleanup EXIT

# Until `release`, a daemon that starts hears no other one. Stops if somebody uses a Weave here.
hold() {
  python3 "$(dirname "$0")/no-search.py" > "${TMP}/hold" &
  HOLD_PID=$!
  until grep -q held "${TMP}/hold"; do
    kill -0 "$HOLD_PID" 2>/dev/null || exit 1
    sleep 0.1
  done
}
release() {
  kill "$HOLD_PID"
  wait "$HOLD_PID" 2>/dev/null || true
  HOLD_PID=""
}

# folders <name>: where the system says that this one has its settings, its data and its socket.
folders() {
  dir="${TMP}/$1"
  if [[ "$OS" == "Darwin" ]]; then
    FOLDERS=(HOME="${dir}/home" TMPDIR="${dir}/run")
    settings="${dir}/home/Library/Application Support/deskweave"
    data="$settings"
  else
    FOLDERS=(XDG_RUNTIME_DIR="${dir}/run" XDG_CONFIG_HOME="${dir}/config" XDG_DATA_HOME="${dir}/data")
    settings="${dir}/config/deskweave"
    data="${dir}/data/deskweave"
  fi
}

# start <name>: a daemon with its own folders. Only `idle` has the settings that a new user has.
# On a Mac only `icon` puts one into the menu bar, and there it is a program of its own.
start() {
  local dir settings data icon=true
  folders "$1"
  mkdir -p "$settings" "${dir}/run"
  if [[ "$OS" == "Darwin" && "$1" != "icon" ]]; then icon=false; fi
  case "$1" in
    idle) if [[ "$OS" == "Darwin" ]]; then echo '{"icon":false}' > "${settings}/config.json"; fi ;;
    *) echo "{\"icon\":${icon},\"mdns\":false}" > "${settings}/config.json" ;;
  esac
  env -u WAYLAND_DISPLAY -u XDG_SESSION_TYPE DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
    "${FOLDERS[@]}" "$DAEMON_BIN" > "${dir}/log" 2>&1 &
  echo $! > "${dir}/pid"
  DAEMONS="${DAEMONS} $1"
}

ready() { grep -q "ready socket=" "${TMP}/$1/log"; }
its() { sed -n "s/.*ready .* $2=\\([^ ]*\\).*/\\1/p" "${TMP}/$1/log"; }  # its <name> device|tcp

# away <name> <features as JSON>: this daemon, which starts next, is paired with `nobody`, who may
# use these features but does not run any more. Without a device that may use it, a feature does not run.
away() {
  local id cert dir settings data
  folders nobody
  id="$(its nobody device)"
  cert="$(awk '{ printf "%s\\n", $0 }' "${data}/identity/cert.pem")"
  folders "$1"
  mkdir -p "${data}/trusted"
  printf '{"deviceId":"%s","deviceName":"Away","deviceType":"laptop","protocolVersion":8,"certificate":"%s","pairedAt":1,"allow":%s}\n' \
    "$id" "$cert" "$2" > "${data}/trusted/${id}.json"
}

# cli <name> <args...>: the command-line program, talking to that daemon
cli() {
  local dir settings data
  folders "$1"
  shift
  env "${FOLDERS[@]}" "$CLI_BIN" "$@"
}

# wait_for <what> <command...>: until the command succeeds, at most 30 s
wait_for() {
  local what="$1"
  shift
  for _ in $(seq 1 300); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.1
  done
  echo "error: timed out waiting for ${what}; the last answer was:" >&2
  "$@" >&2 || true
  return 1
}

end() {
  cli "$1" stop >/dev/null
  wait "$(pid_of "$1")"
}

says() {  # says <name> <text> <args...>: the CLI's answer contains the text
  local name="$1" text="$2"
  shift 2
  local answer
  answer="$(cli "$name" "$@")"
  echo "$answer"
  [[ "$answer" == *"$text"* ]]
}

read_cpu_ms() {
  if [[ "$OS" == "Linux" ]]; then
    awk -F') ' '{print $2}' "/proc/$1/stat" |
      LC_ALL=C awk -v c="$(getconf CLK_TCK)" '{ printf "%d", (($12 + $13) * 1000) / c + 0.5 }'
  else
    ps -o time= -p "$1" | tr -d '[:space:]' | LC_ALL=C awk -F: '{
      sec = 0
      for (i = 1; i <= NF; i++) sec = sec * 60 + $i
      printf "%d", sec * 1000 + 0.5
    }'
  fi
}
# What macOS counts as the program's own memory, in bytes.
footprint_of() { footprint -f bytes "$1" | sed -n 's/.*Footprint: \([0-9]*\) B.*/\1/p' | head -1; }
proc_status() { awk -v k="$2:" '$1 == k {print $2}' "/proc/$1/status"; }

failed=0
rows=()
check() {  # check <label> <measured> <"<=" or "="> <limit> [unit]
  local status="ok" unit="${5:+ $5}"
  if [[ ! "$2" =~ ^[0-9]+$ ]] || { [[ "$3" == "=" ]] && (( $2 != $4 )); } || (( $2 > $4 )); then
    status="OVER"
    failed=1
  fi
  rows+=("| $1 | $2${unit} | $3 $4${unit} | ${status} |")
}

# How often the threads of a program have begun to run after waiting.
wakeups() {
  cat "/proc/$1"/task/*/status | awk '/^voluntary/ {sum += $2} END {print sum}'
}

report() {
  local table
  table="$(printf '%s\n' "| Check | Measured | Budget | Status |" "|---|---|---|---|" "${rows[@]}")"
  printf '%s\n' "$table"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf '## Budget: %s %s %s\n\n%s\n\n' "$OS" "$ARCH" "$KIND" "$table" >> "$GITHUB_STEP_SUMMARY"
  fi
  exit "$failed"
}

if [[ "$OS" == "Linux" && "$KIND" != "minimal" ]]; then
  command -v Xvfb >/dev/null || { echo "error: Xvfb is needed to measure" >&2; exit 1; }
  export DISPLAY=":97"
  Xvfb "$DISPLAY" -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 &
  XVFB_PID=$!
  wait_for "Xvfb" test -S "/tmp/.X11-unix/X97"
fi

if [[ "$KIND" == "window" ]]; then
  # 9179136 until zbus 5.19.3, which brings 44 KB more of a part that the app never uses.
  # Measured: 5.52 MB on a Mac, 9.22 MB on Linux. With what reads pictures for Slint it would be 0.9 MB more
  # (vendor/i-slint-backend-winit/README.md).
  check "Window: file size" "$(wc -c < "$WINDOW_BIN" | tr -d '[:space:]')" "<=" "${MAX_WINDOW_BYTES:-9224192}" bytes
  python3 "$(dirname "$0")/no-search.py" check
  start idle
  wait_for "daemon 'idle'" ready idle
  if [[ "$OS" == "Darwin" ]]; then  # CI cannot press a window on a Mac reliably, but it can open one
    mkdir "${TMP}/window"
    # Each frame is a new picture, and the old ones must be given back. Twice the scale makes them larger,
    # here about 4 MB each, because the screen of CI cuts the window. A real Retina display needs more.
    HOME="${TMP}/window" TMPDIR="${TMP}/idle/run" SLINT_SCALE_FACTOR=2 \
      "$WINDOW_BIN" > "${TMP}/window/log" 2>&1 &
    echo $! > "${TMP}/window/pid"
    DAEMONS="${DAEMONS} window"
    look() { bytes="$(footprint_of "$(pid_of window)")"; }
    # Without any picture it would need up to 7 MB, with Apple silicon 10.7, and look wonderfully light. With one at least 15.
    drawn() { look; (( ${bytes:-0} >= 12582912 )); }
    wait_for "the first picture of the window" drawn
    # 20 s after it, the window says that it has found nothing: that late picture must be given back, too.
    sleep 23
    for _ in $(seq 10); do
      look || true
      if (( ${bytes:-0} <= MAX_WINDOW_OWN_KIB * 1024 )); then break; fi
      sleep 1
    done
    check "Window: memory (footprint)" "$((${bytes:-0} / 1024))" "<=" "$MAX_WINDOW_OWN_KIB" KiB
    if (( ${bytes:-0} < 12582912 )); then echo "error: the window is gone" >&2; exit 1; fi
    report
  fi
  # opens <name> <program> [argument...]
  opens() {
    local name="$1"
    shift
    mkdir "${TMP}/${name}"
    env -u WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS="unix:path=${XDG_RUNTIME_DIR:-/nonexistent}/bus" \
      XDG_RUNTIME_DIR="${TMP}/idle/run" \
      "$@" > "${TMP}/${name}/log" 2>&1 &
    echo $! > "${TMP}/${name}/pid"
    DAEMONS="${DAEMONS} ${name}"
    pid="$(pid_of "$name")"
    wait_for "the window" xdotool search --onlyvisible --pid "$pid"
  }
  closes() {  # by its button, and with exit code 0
    xdotool mousemove 1024 28 click 1
    wait_for "the end of the window" bash -c "! kill -0 $pid"
    wait "$pid"
  }
  opens window "$WINDOW_BIN"
  sleep 3
  check "Window: CPU time to start" "$(read_cpu_ms "$pid")" "<=" 200 ms
  # 10 s after it was opened it says once that it has found nothing. Only then it rests, with that line in its memory.
  sleep 10
  check "Window: memory (PSS)" "$(awk '$1 == "Pss:" {print $2}' "/proc/${pid}/smaps_rollup")" "<=" 15360 KiB
  before="$(read_cpu_ms "$pid")"
  woken="$(wakeups "$pid")"
  sleep 10
  check "Window: CPU time over 10 s, at rest" "$(($(read_cpu_ms "$pid") - before))" "<=" 20 ms
  check "Window: wakeups over 10 s, at rest" "$(($(wakeups "$pid") - woken))" "<=" 5 ""
  closes
  opens look "$LOOK_BIN" device light 1060x640
  sleep 1
  xdotool mousemove 785 177 click 1  # "Send files": four steps a second, for 11 s
  sleep 0.5
  before="$(read_cpu_ms "$pid")"
  woken="$(wakeups "$pid")"
  sleep 10
  sending="$(($(read_cpu_ms "$pid") - before))"
  check "Window: CPU time over 10 s, sending files" "$sending" "<=" 200 ms
  # A press beside the button would look wonderfully light. Each step wakes the window at least once.
  if (( $(wakeups "$pid") - woken < 30 )); then echo "error: the window did not send" >&2; exit 1; fi
  # The same once more, minimized: what the service says still comes, but there is nothing to draw. Here no desktop says it.
  sleep 2
  xdotool mousemove 785 177 click 1
  xprop -id "$(xdotool search --onlyvisible --pid "$pid" | tail -1)" -f _NET_WM_STATE 32a -set _NET_WM_STATE _NET_WM_STATE_HIDDEN
  sleep 1
  woken="$(wakeups "$pid")"
  sleep 8
  woken="$(($(wakeups "$pid") - woken))"
  check "Window: wakeups over 8 s, sending files, minimized" "$woken" "<=" 120 ""
  if (( woken < 24 )); then echo "error: the minimized window did not send" >&2; exit 1; fi
  closes
  opens copied "$LOOK_BIN" login-line light 1060x640
  sleep 1
  xdotool mousemove 961 513 click 1  # "Copy the line". What reaches the clipboard for it must not stay awake.
  wait_for "the press" grep -q copied "${TMP}/copied/log"
  sleep 1
  woken="$(wakeups "$pid")"
  sleep 10
  check "Window: wakeups over 10 s, after a copy" "$(($(wakeups "$pid") - woken))" "<=" 5 ""
  closes
  report
fi

hold
if [[ -z "$KIND" ]]; then
  start nobody
  wait_for "daemon 'nobody'" ready nobody
  end nobody
  DAEMONS=""
  if [[ "$OS" == "Darwin" ]]; then start icon; fi
  away clipboard '["clipboard"]'
  start clipboard
  away files '["files-receive","files-send"]'
  start files
  away notifications '["notifications-receive"]'
  start notifications
  if [[ "$OS" == "Linux" ]]; then  # CI cannot give a Mac the permission to inject input
    start kvm
    start driving
  fi
fi
for name in $DAEMONS; do
  wait_for "daemon '${name}'" ready "$name"
done
release
start idle
wait_for "daemon 'idle'" ready idle
name=""
cli idle status >/dev/null
# A daemon that does not do its work would look wonderfully light.
if [[ -z "$KIND" ]]; then
  wait_for "receiving files" says files "receive: on" files
  wait_for "sending files" says files "send:    on" files
  wait_for "receiving notifications" says notifications "receive: on" notifications
  wait_for "clipboard sync" says clipboard "sync on" clipboard
  if [[ "$OS" == "Linux" ]]; then
    wait_for "the X11 clipboard" says clipboard "backend x11" clipboard
    # These two are connected. A pushed pointer would have to cross from one to the other.
    port="$(its kvm tcp)"
    kvm_id="$(its kvm device)"
    driving_id="$(its driving device)"
    cli driving connect "127.0.0.1:${port}" >/dev/null
    # `driving` shows the number while this runs, and `kvm` types it.
    cli driving number show > "${TMP}/number" 2>&1 &
    shows=$!
    number_of() { sed -n 's/^number \([0-9]\{4\}\)$/\1/p' "${TMP}/number" | head -1 | grep .; }
    wait_for "the number" number_of
    wait_for "the pairing" cli kvm number "$driving_id" "$(number_of)"
    kill "$shows" 2>/dev/null || true
    wait_for "the pairing there" cli driving allow "$kvm_id" control
    cli kvm allow "$driving_id" be-controlled >/dev/null
    sleep 1  # each change ends the link, and a second one within 0.5 s is refused
    cli driving connect "127.0.0.1:${port}" >/dev/null
    cli driving kvm place "$kvm_id" right >/dev/null
    wait_for "the link with the new choice" says driving "connected" devices
    wait_for "the X11 input backend" says kvm "backend x11" kvm
    wait_for "the X11 input capture" says driving "send on, capture x11, home" kvm
  else
    wait_for "the macOS clipboard" says clipboard "backend macos" clipboard
    icon_of() { pgrep -P "$(pid_of "$1")" -x deskweave-icon; }
    wait_for "the icon in the menu bar" icon_of icon
  fi
fi

sleep 10
for name in $DAEMONS; do
  ps -o rss= -p "$(pid_of "$name")" | tr -d '[:space:]' > "${TMP}/${name}/rss"
  read_cpu_ms "$(pid_of "$name")" > "${TMP}/${name}/cpu"
done
if [[ "$OS" == "Darwin" && -z "$KIND" ]]; then
  if icon_of idle; then echo "error: an icon that is turned off runs" >&2; exit 1; fi
  icon_cpu="$(read_cpu_ms "$(icon_of icon)")"
fi
sleep 30

check "\`deskweaved\` file size" "$(wc -c < "$DAEMON_BIN" | tr -d '[:space:]')" "<=" "$MAX_DAEMON_BYTES" bytes
check "\`deskweave\` file size" "$(wc -c < "$CLI_BIN" | tr -d '[:space:]')" "<=" "$MAX_CLI_BYTES" bytes
if [[ "$KIND" == "minimal" ]]; then
  # What GNOME and KDE need for their question and for PipeWire is 0.5 MB of it (plan 11).
  check "\`deskweave-media\` file size" "$(wc -c < "$MEDIA_BIN" | tr -d '[:space:]')" "<=" 3750000 bytes
fi
for name in $DAEMONS; do
  case "$name" in
    idle) when="idle" ;;
    clipboard) when="clipboard for a device that is away" ;;
    files) when="files for a device that is away" ;;
    notifications) when="notifications of a device that is away" ;;
    kvm) when="a connected computer may control this one" ;;
    driving) when="this one may control a connected neighbour, pointer at home" ;;
    icon) when="with the icon in the menu bar" ;;
  esac
  if [[ "$name" == "idle" ]]; then SEARCH_RSS_KIB=0 SEARCH_ANON_KIB=0; fi  # the last one
  pid="$(pid_of "$name")"
  check "CPU time over 30 s, ${when}" "$(($(read_cpu_ms "$pid") - $(cat "${TMP}/${name}/cpu")))" "<=" "$MAX_CPU_MS" ms
  if [[ "$OS $ARCH" == "Darwin arm64" ]]; then
    own="$(footprint_of "$pid")"
    check "Own memory (footprint), ${when}" "$((${own:-99999999} / 1024))" "<=" "$MAX_DAEMON_OWN_KIB" KiB
  else
    check "Total memory (RSS), ${when}" "$(cat "${TMP}/${name}/rss")" "<=" "$((MAX_RSS_KIB - SEARCH_RSS_KIB))" KiB
  fi
  if [[ "$OS" == "Linux" ]]; then
    check "Own memory (RssAnon), ${when}" "$(proc_status "$pid" RssAnon)" "<=" "$((MAX_ANON_KIB - SEARCH_ANON_KIB))" KiB
    check "Threads, ${when}" "$(proc_status "$pid" Threads)" "=" 1
  fi
done

if [[ "$OS" == "Darwin" && -z "$KIND" ]]; then
  pid="$(icon_of icon)"
  own="$(footprint_of "$pid")"
  check "\`deskweave-icon\` file size" "$(wc -c < "$ICON_BIN" | tr -d '[:space:]')" "<=" "$MAX_ICON_BYTES" bytes
  check "Icon: own memory (footprint)" "$((${own:-99999999} / 1024))" "<=" "$MAX_ICON_OWN_KIB" KiB
  check "Icon: total memory (RSS)" "$(ps -o rss= -p "$pid" | tr -d '[:space:]')" "<=" "$MAX_ICON_RSS_KIB" KiB
  used="$(($(read_cpu_ms "$pid") - icon_cpu))"
  # A new runner tells all programs once, some minutes after its start, that the look of the desktop has changed. Then macOS draws
  # our icon again: 50 and 130 ms. An icon that does not rest is over the limit the second time, too.
  if ((used > MAX_ICON_CPU_MS)); then
    rows+=("| Icon: CPU time over 30 s, the first time | ${used} ms | <= ${MAX_ICON_CPU_MS} ms | measured again |")
    icon_cpu="$(read_cpu_ms "$pid")"
    sleep 30
    used="$(($(read_cpu_ms "$pid") - icon_cpu))"
  fi
  check "Icon: CPU time over 30 s" "$used" "<=" "$MAX_ICON_CPU_MS" ms
fi
# Every daemon stops when it is told to, with exit code 0.
# At rest means alone: nobody has found anybody else.
for name in $DAEMONS; do
  known=1 connected=0
  case "$name" in idle | icon) known=0 ;; kvm | driving) connected=1 ;; esac
  devices="$(cli "$name" devices --json)"
  if [[ "$(grep -o '"id":' <<< "$devices" | wc -l)" -ne $known ]] ||
    [[ "$(grep -o '"connected":true' <<< "$devices" | wc -l)" -ne $connected ]]; then
    echo "error: '${name}' was not alone: ${devices}" >&2
    exit 1
  fi
done
for name in $DAEMONS; do end "$name"; done
DAEMONS=""

report
