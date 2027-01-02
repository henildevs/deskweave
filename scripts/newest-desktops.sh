#!/usr/bin/env bash
# The desktop tests on the newest desktops, in a container: GNOME, and sway. KDE has a script of its own, which always uses
# the newest one. Usage: newest-desktops.sh gnome <folder of the programs>, or
#   newest-desktops.sh sway <target/debug, with the programs, and the tests as `clipboard`, `kvm`, `kvm_capture`, `icon`, `deskweave_media` and `session`>. Needs Docker.
set -euo pipefail
# shellcheck source=scripts/fedora.sh
. "$(dirname "$0")/fedora.sh"
if [[ $1 != inside ]]; then
  # The tests know the folder of the repository by its name.
  REPO="$(cd "$(dirname "$0")/.." && pwd)"
  in_fedora "$2" "$1" "$REPO"
fi
if [[ $2 == gnome ]]; then
  install gnome-shell xorg-x11-server-Xwayland xorg-x11-server-Xvfb libX11 libXtst libxkbcommon-x11 dbus-daemon dbus-tools procps-ng util-linux shadow-utils \
    python3-dbusmock python3-gobject gtk4 dconf glib2 pipewire pipewire-utils wireplumber xdg-desktop-portal xdg-desktop-portal-gnome xdg-desktop-portal-gtk \
    mesa-dri-drivers adwaita-icon-theme dejavu-sans-fonts
  rpm -q gnome-shell xdg-desktop-portal-gnome
  useradd -m tester
  # GNOME 51 does not start without the bus of the system and its logins.
  mkdir -p /run/dbus /run/systemd/seats
  mkdir -p -m 1777 /tmp/.X11-unix
  # It has a lock screen only where the login manager answers, so this one is pretended, too.
  gdm=org.gnome.DisplayManager
  printf '<busconfig><policy context="default"><allow own="%s"/><allow send_destination="%s"/></policy></busconfig>' "$gdm" "$gdm" \
    > /etc/dbus-1/system.d/try.conf
  dbus-daemon --system --fork
  python3 -m dbusmock --system --template logind > /tmp/logind.log 2>&1 &
  python3 -m dbusmock --system "$gdm" /org/gnome/DisplayManager/Manager "$gdm.Manager" > /tmp/gdm.log 2>&1 &
  gdbus wait --system --timeout 20 org.freedesktop.login1
  gdbus wait --system --timeout 20 "$gdm"
  gdbus call --system --dest "$gdm" --object-path /org/gnome/DisplayManager/Manager \
    --method org.freedesktop.DBus.Mock.AddProperty "$gdm.Manager" Version "<'51.0'>"
  # Both at the same time, each on a GNOME of its own: one after the other they need 6 minutes, most of it waiting.
  runuser -u tester -- env TEST=gnome-screen-test.py /scripts/gnome-desktop-test.sh /weave 2>&1 | sed -u 's/^/picture: /' &
  status=0
  runuser -u tester -- /scripts/gnome-desktop-test.sh /weave || status=$?
  wait $! || status=$?
  exit "$status"
fi
install sway labwc wlr-randr swaylock wl-clipboard dbus-daemon xorg-x11-server-Xvfb xclip xdotool setxkbmap xrandr xsetroot xprop xwininfo xterm procps-ng findutils util-linux \
  shadow-utils mesa-dri-drivers xkeyboard-config libxkbcommon-x11 libXcursor libXi pipewire-libs
rpm -q sway labwc wl-clipboard pipewire-libs
useradd -m tester
# The tests are built already, and there is no cargo here.
cat > /usr/local/bin/cargo <<'X'
#!/usr/bin/env bash
# cargo test [--lib] [--test <name>]... [filter] [-- <options>]
tests=() rest=()
while (($#)); do
  case $1 in
    --no-run) exit ;;
    --test) tests+=("$2"); shift ;;
    --lib) tests+=(deskweave_media) ;;
    -p) shift ;;
    test | --locked) ;;
    --) rest+=("${@:2}"); break ;;
    *) rest+=("$1") ;;
  esac
  shift
done
for test in "${tests[@]}"; do "/weave/$test" "${rest[@]}" || exit; done
X
chmod 755 /usr/local/bin/cargo
cd "$3/crates/deskweave"
exec runuser -u tester -- /scripts/desktop-tests.sh
