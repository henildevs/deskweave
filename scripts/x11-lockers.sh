#!/usr/bin/env bash
# The lock screens that people have on X11, each on a display of its own that nobody sees: it must get the mouse and the keyboard while
# the pointer is at another computer, and nothing behind it may be seen. Usage: x11-lockers.sh <a built test program> <the test in it>
# The packages it needs are in the job `x11-lockers` of .github/workflows/ci.yml.
set -euo pipefail
test="$(realpath "$1")"
name="$2"
out="$(mktemp -d /tmp/dw-lockers.XXXXXX)"
trap 'rm -rf "$out"' EXIT
unset DISPLAY WAYLAND_DISPLAY XAUTHORITY DBUS_SESSION_BUS_ADDRESS
cd "$(dirname "$0")/../crates/deskweave"
failed=0
try() {  # try <name> <desktop> <command>
  local home="$out/$1"
  mkdir -p "$home" && mkdir -m 700 "$home/run"
  if HOME="$home" XDG_RUNTIME_DIR="$home/run" XDG_CURRENT_DESKTOP="$2" QT_QUICK_BACKEND=software DESKWEAVE_TEST_LOCKER="$3" \
    timeout --kill-after 5 90 dbus-run-session -- "$test" "$name" --exact --nocapture > "$home/log" 2>&1 &&
    grep -q '^test result: ok. 1 passed' "$home/log"; then
    echo "ok   $1: $(grep -oE '(home|locked) .* after' "$home/log")"
  else
    echo "FAIL $1"
    tail -n 30 "$home/log"
    failed=1
  fi
}
try i3lock "" "exec i3lock -n"
try slock "" "exec slock"
try xsecurelock "" "XSECURELOCK_SAVER=saver_blank exec xsecurelock"
try xscreensaver "" "xscreensaver --no-splash & sleep 3; xscreensaver-command --lock; wait"
try xfce XFCE "xfce4-screensaver & sleep 4; xfce4-screensaver-command --lock; wait"
try mate MATE "mate-screensaver --no-daemon & sleep 3; mate-screensaver-command --lock; wait"
try cinnamon X-Cinnamon "cinnamon-screensaver & sleep 5; cinnamon-screensaver-command --lock; wait"
try kde KDE "$(command -v ksmserver) & sleep 4; dbus-send --session --type=method_call --dest=org.freedesktop.ScreenSaver /ScreenSaver org.freedesktop.ScreenSaver.Lock; wait"
exit "$failed"
