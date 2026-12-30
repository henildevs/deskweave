#!/usr/bin/env bash
# Two daemons, one of them on a GNOME Shell without a screen: the bare pointer crosses, files that are
# dragged go along, and with a window, a scroll bar or marked text in its hand it stays at home. It also leaves while the other
# computer controls this one. In a folder, a runtime folder and a session bus of its own; it
# touches nothing of the desktop of whoever runs it. Usage: gnome-desktop-test.sh <folder of the programs> [rounds]
# With TEST=gnome-screen-test.py it is the picture of the screen instead, and the folder has `capture`, an example of deskweave-media.
# Needs on Ubuntu: gnome-shell xwayland xvfb dbus procps python3-gi gir1.2-gtk-4.0 xdg-desktop-portal-gnome
#   xdg-desktop-portal-gtk pipewire wireplumber dconf-gsettings-backend libgl1-mesa-dri adwaita-icon-theme fonts-dejavu-core
set -euo pipefail
bin="$(cd "$1" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
dir="$(mktemp -d /tmp/dw-gnome.XXXXXX)"
clean() {
  for _ in {1..50}; do  # the document portal has a file system in there, which goes a moment after it
    if rm -rf "$dir" 2> /dev/null; then return; fi
    sleep 0.1
  done
  echo "left behind: $dir"
}
trap clean EXIT
mkdir -m 700 "$dir/run"
unset DISPLAY WAYLAND_DISPLAY XAUTHORITY DBUS_SESSION_BUS_ADDRESS
status=0
env HOME="$dir" XDG_RUNTIME_DIR="$dir/run" XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME TRY_DIR="$dir" \
  timeout --kill-after 10 "${LIMIT:-300}" dbus-run-session -- \
  /usr/bin/python3 -u "$here/${TEST:-gnome-desktop-test.py}" "$bin" "${2:-3}" || status=$?
if [[ $status != 0 ]]; then
  echo "exit code $status"
  tail -n 40 "$dir"/*.log
fi
exit "$status"
