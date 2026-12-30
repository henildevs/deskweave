#!/usr/bin/env bash
# Two daemons, one of them on a KDE Plasma 6 without a screen, in a container: a no stays a no, the pointer goes over and comes
# home at the right height, and it comes home when KDE locks, when a part of it ends, and with its
# keys.
# Plasma 5.27 has no portal for this, so there strips along the edges do it: IMAGE=ubuntu:24.04.
# With `capture` in the folder, an example of deskweave-media, the picture of the screen comes after that.
# Usage: kde-desktop-test.sh <folder of the programs> [rounds]. Needs Docker, and `modprobe vgem`: a graphics card without a
# picture, or KWin finds nothing to draw with.
set -euo pipefail
# shellcheck source=scripts/fedora.sh
. "$(dirname "$0")/fedora.sh"
if [[ $1 != inside ]]; then in_fedora "$1" "${2:-3}"; fi
tests=(kde-desktop-test.py) more=()
if command -v apt-get > /dev/null; then
  packages=(dbus procps python3 xvfb libx11-6 libxtst6 kwin-wayland qtwayland5 libgl1-mesa-dri xdg-desktop-portal xdg-desktop-portal-kde pipewire
    fonts-dejavu-core xkb-data wev)
  export DEBIAN_FRONTEND=noninteractive KDE_SESSION_VERSION=5
  { apt-get -o Acquire::Retries=3 update && apt-get -o Acquire::Retries=3 install -y --no-install-recommends "${packages[@]}"; } > /tmp/apt.log 2>&1 ||
    { tail /tmp/apt.log; exit 1; }
  dpkg-query -W kwin-wayland xdg-desktop-portal xdg-desktop-portal-kde
else
  export KDE_SESSION_VERSION=6
  # With the parts that its question for the screen is made of.
  if [[ -e /weave/capture ]]; then tests+=(kde-screen-test.py) more=(wireplumber pipewire-utils kpipewire plasma-workspace libkscreen); fi
  install dbus-daemon dbus-tools procps-ng python3 xorg-x11-server-Xvfb libX11 libXtst xorg-x11-server-Xwayland kwin libglvnd-gles libglvnd-egl mesa-libEGL mesa-libgbm mesa-dri-drivers \
    qt6-qtwayland xdg-desktop-portal xdg-desktop-portal-kde pipewire dejavu-sans-fonts gtk4 python3-gobject gobject-introspection xkeyboard-config "${more[@]}"
  rpm -q kwin xdg-desktop-portal xdg-desktop-portal-kde
fi
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run TRY_DIR=/tmp/try XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR" "$TRY_DIR"
mkdir -p -m 1777 /tmp/.X11-unix
# Nobody can type a password here. KDE starts this one when it locks, and unlocks when it ends well.
greeter="$(find /usr/lib* -name kscreenlocker_greet)"
printf '#!/bin/sh\nwhile [ ! -e /tmp/unlock ]; do sleep 0.1; done\n' > "$greeter"
status=0
for test in "${tests[@]}"; do
  dbus-run-session -- python3 -Bu "/scripts/$test" /weave "$2" || { status=$?; break; }
done
if [[ $status != 0 ]]; then
  echo "exit code $status"
  tail -n 40 "$TRY_DIR"/*.log
fi
exit "$status"
