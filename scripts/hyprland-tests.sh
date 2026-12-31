#!/usr/bin/env bash
# The tests of the edge, the clipboard and the screen on the newest Hyprland, in a container with Arch: Fedora does not have it.
# Usage: hyprland-tests.sh <target/debug, with the programs, and the tests as `clipboard`, `kvm` and `deskweave_media`>. Needs Docker.
set -euo pipefail
# shellcheck source=scripts/fedora.sh
. "$(dirname "$0")/fedora.sh"
if [[ $1 != inside ]]; then
  [[ -n ${CI:-} ]] || { echo "This loads drivers into the kernel, so only a machine of GitHub does it." >&2; exit 1; }
  # Hyprland starts only on a display with a driver in the kernel. `vkms` pretends one, and `vgem` lets it draw without a card.
  # That is why the container has all rights: it uses their devices. The machine is thrown away afterwards.
  if ! sudo modprobe -a vkms vgem; then
    sudo apt-get update -q
    sudo apt-get install -yq --no-install-recommends "linux-modules-extra-$(uname -r)" > /dev/null
    sudo modprobe -a vkms vgem
  fi
  # The tests know the folder of the repository by its name.
  REPO="$(cd "$(dirname "$0")/.." && pwd)"
  IMAGE=archlinux@sha256:2ae190ae22928877ca9c8c3b6f4843db3462597fea2c376958402e05715f731c
  DEVICES=/run/udev  # there it finds them
  LIMIT=540  # it takes about 395
  in_fedora "$1" "$REPO"
fi

# The image grows old, and then the new packages are signed with keys that it does not know.
for _ in 1 2 3; do
  if timeout 60 pacman -Sy --noconfirm --needed archlinux-keyring > /tmp/pacman.log 2>&1 \
    && timeout 150 pacman -Su --noconfirm --needed hyprland mesa swaylock wl-clipboard ttf-dejavu util-linux >> /tmp/pacman.log 2>&1; then break; fi
done
pacman -Q hyprland || { tail /tmp/pacman.log; exit 1; }
useradd -m tester
chmod 666 /dev/dri/*
for card in /sys/class/drm/card?; do
  if [[ $(readlink -f "$card") == *vkms* ]]; then echo "/dev/dri/${card##*/}" > /tmp/card; fi
done

# It has the name of sway for the tests, as labwc in desktop-tests.sh.
cat > /usr/local/bin/sway <<'X'
#!/usr/bin/env bash
[[ $1 != --version ]] || exec Hyprland --version
size=$(sed -n 's/^output \* resolution \([0-9x]*\).*/\1/p' "${!#}")
cat > "$XDG_RUNTIME_DIR/hyprland.lua" <<L
hl.monitor({ output = '', mode = '$size@60', position = 'auto', scale = 1 })
hl.config({
  general = { gaps_in = 0, gaps_out = 0, border_size = 0 },
  decoration = { rounding = 0, shadow = { enabled = false }, blur = { enabled = false } },
  animations = { enabled = false },
  misc = { disable_watchdog_warning = true, disable_hyprland_logo = true, disable_splash_rendering = true, force_default_wallpaper = 0 },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  xwayland = { enabled = false },
})
L
# The last one may not have ended yet, and only one can have the display.
exec 9> /tmp/lock
flock 9
export LIBSEAT_BACKEND=noop AQ_DRM_DEVICES XDG_CACHE_HOME=$XDG_RUNTIME_DIR
AQ_DRM_DEVICES=$(< /tmp/card)
# `vkms` has one display. The others are made up by Hyprland itself, as soon as it answers.
for ((n = 1; n < ${WLR_HEADLESS_OUTPUTS:-1}; n++)); do
  for _ in {1..100}; do
    if [[ $(hyprctl -i 0 output create headless "made-up-$n") == ok ]]; then break; fi
    sleep 0.1
  done
done > /dev/null 2>&1 9>&- &
exec Hyprland -c "$XDG_RUNTIME_DIR/hyprland.lua"
X
chmod 755 /usr/local/bin/sway

# It keeps `wlr-randr` waiting for ever when the display is one that it has made up, so it is told in its own words.
cat > /usr/local/bin/wlr-randr <<'X'
#!/usr/bin/env bash
# wlr-randr --output <name> <options>
export XDG_RUNTIME_DIR; XDG_RUNTIME_DIR=$(dirname "$WAYLAND_DISPLAY")
name=$2 mode=640x480 position=auto scale=1 transform=0 disabled=false
shift 2
known=$XDG_RUNTIME_DIR/$name.known
# shellcheck disable=SC1090
if [[ -e $known ]]; then . "$known"; fi
while (($#)); do
  case $1 in
    --custom-mode) mode=$2 ;;
    --pos) position=${2/,/x} ;;
    --scale) scale=$2 ;;
    --transform) if [[ $2 == normal ]]; then transform=0; else transform=$(($2 / 90)); fi ;;
    --off) disabled=true; set -- "$@" "" ;;
  esac
  shift 2
done
declare -p mode position scale transform disabled > "$known"
said=$(timeout 5 hyprctl -i 0 eval "hl.monitor({ output = '$name', mode = '$mode@60', position = '$position', scale = $scale, transform = $transform, disabled = $disabled })")
[[ $said == ok ]] || { echo "$said" >&2; exit 1; }
sleep 0.3
X
chmod 755 /usr/local/bin/wlr-randr

cat > /tmp/run <<'X'
#!/usr/bin/env bash
set -o pipefail
unset DISPLAY WAYLAND_DISPLAY
failed=0
# run <at least so many> <test> <arguments>: the rest is set up in a way that only sway knows, or is not steady here yet.
# What good ones say is only looked at: one that does nothing says that it is skipped, and passes.
run() {
  "/weave/$2" "${@:3}" --test-threads=1 --show-output | tee /tmp/said | sed '/^successes:$/,/^successes:$/d' || failed=1
  ! grep -m 3 ': skipped (' /tmp/said || failed=1
  (($(sed -n 's/^test result.* \([0-9]*\) passed.*/\1/p' /tmp/said) >= $1)) || { echo "$2: too few tests"; failed=1; }
}
export DESKWEAVE_TEST_KVM=wayland DESKWEAVE_TEST_SCREEN=wayland
skip() { printf -- '--skip %s ' "$@"; }
# shellcheck disable=SC2046
run 20 kvm sway_ $(skip two_screens the_right_screen the_layout_of_this of_several_layouts a_hand_drives a_program_gets \
  a_lock_without_a_picture with_a_menu_open when_weave_hangs every_edge)
# shellcheck disable=SC2046
run 14 deskweave_media capture::wayland $(skip another_size every_change that_sleeps dark_from_the_beginning from_a_dark)
export XDG_RUNTIME_DIR; XDG_RUNTIME_DIR=$(mktemp -d)
echo 'output * resolution 640x480' > "$XDG_RUNTIME_DIR/sway.conf"
sway -c "$XDG_RUNTIME_DIR/sway.conf" > /dev/null 2>&1 &
until WAYLAND_DISPLAY=$(cd "$XDG_RUNTIME_DIR" && ls -d wayland-? 2> /dev/null); do sleep 0.1; done
export WAYLAND_DISPLAY DESKWEAVE_TEST_CLIPBOARD=wayland
run 40 clipboard --skip nothing_is_the_last
exit $failed
X
cd "$2/crates/deskweave"
exec runuser -u tester -- bash /tmp/run
