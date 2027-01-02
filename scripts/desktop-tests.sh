#!/usr/bin/env bash
# Runs the clipboard, input and screen tests on private displays: X11 (Xvfb) and Wayland (headless sway and labwc).
# The groups run side by side; each one's output is printed when all are done.
set -euo pipefail

command -v labwc > /dev/null || { echo "error: labwc is missing" >&2; exit 1; }

OUT="$(mktemp -d /tmp/dw-desktop.XXXXXX)"
chmod 700 "$OUT"
SWAY_PID=""
cleanup() {
  if [[ -n "$SWAY_PID" ]]; then
    # While it starts, sway misses a kinder signal, and then this waits forever.
    kill -KILL "$SWAY_PID" 2>/dev/null || true
    wait "$SWAY_PID" 2>/dev/null || true
  fi
  rm -rf "$OUT"
}
trap cleanup EXIT

# Never touch the desktop of whoever runs this.
unset DISPLAY WAYLAND_DISPLAY SWAYSOCK DBUS_SESSION_BUS_ADDRESS XDG_SESSION_TYPE

desktop_test=(cargo test -p deskweave --locked)
one_at_a_time=(-- --nocapture --test-threads=1)
cargo test -p deskweave --test clipboard --test kvm --test kvm_capture --test icon --locked --no-run
cargo test -p deskweave-media --lib --test session --locked --no-run

printf 'xwayland disable\noutput * resolution 640x480\n' > "${OUT}/sway.conf"
XDG_RUNTIME_DIR="$OUT" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
  sway -c "${OUT}/sway.conf" > "${OUT}/sway.log" 2>&1 &
SWAY_PID=$!
WL_SOCK=""
SWAY_SOCK=""
for _ in $(seq 1 100); do
  WL_SOCK="$(find "$OUT" -maxdepth 1 -type s -name 'wayland-*' -printf '%f\n' | head -n 1)"
  SWAY_SOCK="$(find "$OUT" -maxdepth 1 -type s -name 'sway-ipc.*' | head -n 1)"
  [[ -n "$WL_SOCK" && -n "$SWAY_SOCK" ]] && break
  sleep 0.1
done
if [[ -z "$WL_SOCK" || -z "$SWAY_SOCK" ]]; then
  echo "error: headless sway did not start" >&2
  cat "${OUT}/sway.log" >&2
  exit 1
fi

# Else the first displays all try to make it at once, and one of them may end up without its socket.
mkdir -p -m 1777 /tmp/.X11-unix

# The tests that need no swaymsg run on labwc, too, which has the name of sway for them.
mkdir -p "${OUT}/labwc/config"
printf '#!/bin/sh\n[ "$1" = --version ] && exec labwc --version\nexec labwc -C %s\n' "${OUT}/labwc/config" > "${OUT}/labwc/sway"
chmod 755 "${OUT}/labwc/sway"

pids=()
names=()
group() {  # group <name> <command...>
  names+=("$1")
  "${@:2}" > "${OUT}/$1.out" 2>&1 &
  pids+=($!)
}
# Without `-noreset` Xvfb starts anew when its last client leaves, which is between two tests, and the next one may meet that.
group clipboard-x11 env DESKWEAVE_TEST_CLIPBOARD=x11 \
  xvfb-run -a -n 91 -s "-screen 0 1280x1024x24 -noreset" "${desktop_test[@]}" --test clipboard "${one_at_a_time[@]}"
group kvm-x11 env DESKWEAVE_TEST_KVM=x11 \
  xvfb-run -a -n 101 -s "-screen 0 640x480x24 -noreset" "${desktop_test[@]}" --test kvm "${one_at_a_time[@]}"
# The daemons share the display: nobody looks at the pointer.
group drag-pop-up-x11 env DESKWEAVE_TEST_KVM=x11 \
  xvfb-run -a -n 111 -s "-screen 0 1280x1024x24 -noreset" "${desktop_test[@]}" --test icon dragged -- --nocapture --test-threads=4
# Each of these tests starts its own two displays, so they do not have to wait for each other.
group kvm-capture-x11 env DESKWEAVE_TEST_KVM=x11 \
  "${desktop_test[@]}" --test kvm_capture -- --nocapture --test-threads=4
capture=$!
# All others of these tests are in the job `minimal`.
group screen-x11 env DESKWEAVE_TEST_SCREEN=x11 DESKWEAVE_TEST_PIPEWIRE=1 \
  cargo test -p deskweave-media --lib --locked -- capture::x11 capture::pipewire --nocapture
group screen-sway env DESKWEAVE_TEST_SCREEN=wayland \
  cargo test -p deskweave-media --lib --locked capture::wayland -- --nocapture --test-threads=3
group screen-labwc env PATH="${OUT}/labwc:$PATH" DESKWEAVE_TEST_SCREEN=wayland \
  cargo test -p deskweave-media --lib --locked capture::wayland -- --nocapture --test-threads=3
group wayland env XDG_RUNTIME_DIR="$OUT" WAYLAND_DISPLAY="$WL_SOCK" SWAYSOCK="$SWAY_SOCK" \
  DESKWEAVE_TEST_CLIPBOARD=wayland DESKWEAVE_TEST_KVM=wayland \
  "${desktop_test[@]}" --test clipboard --test kvm --test kvm_capture "${one_at_a_time[@]}" --skip sway_
# Each of these starts a sway of its own.
group kvm-sway env DESKWEAVE_TEST_KVM=wayland "${desktop_test[@]}" --test kvm sway_ "${one_at_a_time[@]}"
group kvm-labwc env PATH="${OUT}/labwc:$PATH" DESKWEAVE_TEST_KVM=wayland \
  "${desktop_test[@]}" --test kvm sway_ "${one_at_a_time[@]}" --skip two_screens --skip the_right_screen

# What the view really shows. The other tests of `session` need no display and are in the job `minimal`.
# Beside all groups one look at the display took up to 0.7 s. So these begin when only the longest ones are left.
wait "$capture" || true  # its result is read again below
group view-x11 env DESKWEAVE_TEST_SCREEN=x11 cargo test -p deskweave-media --test session --locked -- --nocapture on_x11:: real::
group view-sway env DESKWEAVE_TEST_SCREEN=wayland cargo test -p deskweave-media --test session --locked real:: -- --nocapture

failed=0
for i in "${!pids[@]}"; do
  rc=0
  wait "${pids[$i]}" || rc=$?
  echo "=== ${names[$i]}: exit code ${rc} ==="
  cat "${OUT}/${names[$i]}.out"
  if (( rc != 0 )); then failed=1; fi
done
exit "$failed"
