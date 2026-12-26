#!/usr/bin/env bash
# Two daemons, one of them on a KDE Plasma 6 without a screen, in a container: a no stays a no, the pointer goes over and comes
# home at the right height, and it comes home when KDE locks, when a part of it ends, and with its
# keys.
# Usage: kde-desktop-test.sh <folder of the programs> [rounds]. Needs Docker, and `modprobe vgem`: a graphics card without a
# picture, or KWin finds nothing to draw with.
set -euo pipefail
if [[ $1 != inside ]]; then
  # Fedora 45 has the newest KDE of all distributions, and the packages are always the newest ones. The image is always the same
  # one, as it runs with all rights. The third is a second place for it.
  one=fedora@sha256:a7d72ba2745b100a3351087472e5ee7b2450af7cf331e7673007e3817612839c
  for image in ${IMAGE:-"$one" "$one" quay.io/fedora/fedora@sha256:d6fed9d867dfa666f09fb8b1a2447b8e80bc63fefd59c6b2e1860232f19605e3}; do
    if timeout 120 docker pull -q "$image"; then break; fi
  done
  exec docker run --rm --init --privileged --shm-size 1g -v "$(cd "$1" && pwd):/weave:ro" -v "$(cd "$(dirname "$0")" && pwd):/scripts:ro" \
    "$image" timeout --kill-after 10 "${LIMIT:-420}" bash /scripts/kde-desktop-test.sh inside "${2:-3}"
fi
packages=(dbus-daemon dbus-tools procps-ng python3 xorg-x11-server-Xvfb libX11 libXtst xorg-x11-server-Xwayland kwin libglvnd-gles libglvnd-egl mesa-libEGL mesa-libgbm mesa-dri-drivers
  qt6-qtwayland xdg-desktop-portal xdg-desktop-portal-kde pipewire dejavu-sans-fonts xkeyboard-config)
install() {
  timeout 100 dnf -qy "$@" install --setopt=install_weak_deps=False --setopt=retries=10 "${packages[@]}" > /tmp/dnf.log 2>&1
}
# The third try does without the list of mirrors. Without KDE the test fails.
install || install --refresh || {
  find /usr/share/dnf5/repos.d /etc/yum.repos.d -name 'fedora*.repo' -exec \
    sed -i 's/^metalink=/#&/; s|^#baseurl=http://download.example/|baseurl=https://dl.fedoraproject.org/|' {} + 2> /dev/null
  install --refresh --disable-repo='*openh264'
} || { tail /tmp/dnf.log; exit 1; }
rpm -q kwin xdg-desktop-portal xdg-desktop-portal-kde
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run TRY_DIR=/tmp/try XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR" "$TRY_DIR"
mkdir -p -m 1777 /tmp/.X11-unix
# Nobody can type a password here. KDE starts this one when it locks, and unlocks when it ends well.
greeter="$(find /usr/lib* -name kscreenlocker_greet)"
printf '#!/bin/sh\nwhile [ ! -e /tmp/unlock ]; do sleep 0.1; done\n' > "$greeter"
status=0
dbus-run-session -- python3 -Bu /scripts/kde-desktop-test.py /weave "$2" || status=$?
if [[ $status != 0 ]]; then
  echo "exit code $status"
  tail -n 40 "$TRY_DIR"/*.log
fi
exit "$status"
