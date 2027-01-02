#!/bin/bash
# Tries a disk image on this Mac: opens it, copies the app out of it, looks at its signature and its parts,
# starts it, and ends it. From the image itself it must start no daemon.
# Everything is in a folder of its own, with settings and ports of its own. /Applications is not touched.
# A file that was not downloaded has no mark of a download, so macOS does not warn here.
set -euo pipefail

if [ $# -lt 2 ]; then
  echo "Usage: $0 <image> <x86_64 or arm64, or both: what each program must contain>" >&2
  exit 2
fi
image=$1
shift
kinds=$(printf '%s\n' "$@" | sort | xargs)

tmp=$(cd "$(mktemp -d /tmp/dwi.XXXXXX)" && pwd -P)
volume=""
no() { echo "error: $*" >&2; exit 1; }
# limit <seconds> <command>...: macOS has no `timeout`.
limit() { perl -e 'alarm shift; exec @ARGV or exit 127' "$@"; }
# Only those that lie in one of our two folders. A Weave that somebody uses here goes on.
ours() { echo "^($tmp|${volume:-$tmp})/.*/deskweave$1( |\$)"; }
cleanup() {
  pkill -KILL -f "$(ours '(d|-ui|-icon)')" || true
  [ -z "$volume" ] || limit 60 hdiutil detach -quiet -force "$volume" || true
  rm -rf "$tmp"
}
trap cleanup EXIT

folders=(HOME="$tmp/home" TMPDIR="$tmp/run")
settings="$tmp/home/Library/Application Support/deskweave"
mkdir -p "$tmp/home" "$tmp/run"
python3 "$(dirname "$0")/no-search.py" check # it uses the ports that people have
# opens <Weave.app> [-n]: like a double click, but with our folders. -n: also if macOS thinks that it runs.
opens() {
  local name args=("${@:2}")
  for name in "${folders[@]}"; do args+=(--env "$name"); done
  limit 60 open "${args[@]}" "$1" || no "macOS does not open $1"
}
# within <seconds> <what> <command>...
within() {
  local end=$((SECONDS + $1)) what=$2
  shift 2
  until "$@"; do
    [ $SECONDS -lt "$end" ] || no "not in time: $what"
    sleep 0.2
  done
}
runs() { pgrep -f "$(ours "$1")" > /dev/null; }
gone() { ! runs "$1"; }
ends() { pkill -f "$(ours "$1")"; within 10 "the end of deskweave$1" gone "$1"; }

limit 60 hdiutil verify -quiet "$image" || no "the image is damaged"
limit 60 hdiutil attach -nobrowse -readonly -plist "$image" > "$tmp/attached" || no "the image does not open"
volume=$(sed -n 's,.*<string>\(/Volumes/.*\)</string>.*,\1,p' "$tmp/attached")
[ -d "$volume" ] || no "the image is not in /Volumes"
[ "$(readlink "$volume/Applications")" = /Applications ] || no "no way to Applications in the image"
apps=("$volume"/*.app)
[ ${#apps[@]} = 1 ] && [ -d "${apps[0]}" ] || no "not one app in the image"
python3 "$(dirname "$0")/../packaging/mac-image/layout.py" check "$volume" || no "the image would open without its look"

# RELEASED=true: signed with our certificate. By its fingerprint macOS knows each version as the same app, so it never
# changes. All else is signed "ad hoc".
flags="adhoc,runtime"
if [ "${RELEASED:-}" = true ]; then
  flags=runtime
  fits() { # <the ID> <what has it>
    codesign --verify -R="identifier \"$1\" and certificate leaf = H\"5cd60947045a067aa69dc7bc87ad398a7801ba70\"" "$2" ||
      no "macOS would take $1 for another program than in the last version"
  }
  fits io.github.withweave.weave "${apps[0]}"
  fits deskweaved "${apps[0]}/Contents/MacOS/deskweaved" # started at login, macOS may ask for it alone
  fits io.github.withweave.weave.icon "${apps[0]}"/Contents/Helpers/*.app # macOS 26 asks people whether it may be there
fi
signed() { codesign --verify --deep --strict --all-architectures "$1" || no "the signature is broken"; }
# Before the start: macOS answers a broken one with a question on the screen, and waits.
signed "${apps[0]}"
screen=$(echo "${apps[0]}"/Contents/Helpers/*" Screen.app")
if [ "${RELEASED:-}" = true ] && [ -d "$screen" ]; then
  fits "$(plutil -extract CFBundleIdentifier raw "${apps[0]}/Contents/Info.plist").screen" "$screen"
fi

echo "From the image: a window, and no daemon."
opens "${apps[0]}" -n
within 30 "the window from the image" runs -ui
for _ in 1 2 3 4 5 6 7 8 9 10; do
  sleep 0.5
  gone d || no "a daemon runs from the image"
  gone -icon || no "an icon runs from the image"
done
[ ! -e "$tmp/run/deskweave/ctl.sock" ] || no "a daemon was started from the image"
runs -ui || no "the window from the image did not stay"
ends -ui

echo "Copied, as somebody does who drags it to Applications."
app="$tmp/Applications/$(basename "${apps[0]}")"
ditto "${apps[0]}" "$app"
limit 60 hdiutil detach -quiet "$volume" || limit 60 hdiutil detach -quiet -force "$volume" || no "the image does not close"
volume=""
signed "$app"
helpers="$app/Contents/Helpers/$(basename "$app" .app)"
inner="$helpers Icon.app"
programs=(deskweave deskweaved deskweave-ui deskweave-icon)
if [ -d "$helpers Screen.app" ]; then programs+=(deskweave-media); fi
for program in "${programs[@]}"; do
  file="$app/Contents/MacOS/$program"
  case $program in
    deskweave-icon) file="$inner/Contents/MacOS/$program" ;;
    deskweave-media) file="$helpers Screen.app/Contents/MacOS/$program" ;;
  esac
  its=$(lipo -archs "$file" | xargs -n 1 | sort | xargs)
  [ "$its" = "$kinds" ] || no "$program is for \"$its\", not for \"$kinds\""
  # What is built at home could carry somebody's name. This says only that there is one.
  # Read byte by byte: `strings` leaves out the part for another Mac, and names with an accent.
  homes=$(LC_ALL=C grep -aoE '/Users/[^/[:cntrl:]]+/' "$file" | sort -u || true)
  [ -z "$homes" ] || [ "$homes" = /Users/runner/ ] || no "$program contains the path of a home folder, and not GitHub's"
  for kind in $kinds; do
    says=$(codesign -dv --arch "$kind" "$file" 2>&1)
    grep -q "^CodeDirectory .*flags=.*($flags)" <<< "$says" || no "$program for $kind is not signed with \"$flags\""
    # No Mac at GitHub is that old, so nobody would notice.
    oldest=$(vtool -arch "$kind" -show-build "$file" | awk '$1 == "minos" || $1 == "version" { print $2; exit }')
    if [ -z "$oldest" ] || ! printf '%s\n' "$oldest" 13.0 | sort -V -C; then no "$program for $kind needs macOS \"$oldest\""; fi
  done
done
python3 "$(dirname "$0")/shipped.py" "$app/Contents/MacOS"/* "$app/Contents/Helpers"/*.app/Contents/MacOS/*
has() { # <Info.plist> <key> <value>
  local its
  its=$(plutil -extract "$2" raw "$1")
  [ "$its" = "$3" ] || no "$1: $2 is \"$its\", not \"$3\""
}
has "$app/Contents/Info.plist" LSMinimumSystemVersion 13.0
for place in DownloadsFolder DesktopFolder DocumentsFolder RemovableVolumes NetworkVolumes; do
  has "$app/Contents/Info.plist" "NS${place}UsageDescription" "$(basename "$app" .app) saves the files you receive, and reads those you send."
done
for file in icon.icns copyright.txt licences.txt font-license.txt; do
  [ -s "$app/Contents/Resources/$file" ] || no "$file is not in the app"
done

echo "Started for the first time: a window, and no daemon before somebody presses \"Go on\"."
cli() { limit 20 env "${folders[@]}" "$app/Contents/MacOS/deskweave" "$@"; }
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$(dirname "$0")/../Cargo.toml" "$(dirname "$0")/../crates/deskweave/Cargo.toml" | head -1)
for program in deskweave deskweaved; do # the half for this Mac says it; the other one is from the same build
  its=$(limit 20 "$app/Contents/MacOS/$program" --version)
  [ "$its" = "$program $version" ] || no "$program says \"$its\", and Cargo.toml says \"$version\""
done
has "$inner/Contents/Info.plist" LSMinimumSystemVersion 13.0
has "$inner/Contents/Info.plist" CFBundleIdentifier io.github.withweave.weave.icon
# With the name of the app, `open -a` found the icon.
has "$inner/Contents/Info.plist" CFBundleName "$(basename "$app" .app) Icon"
has "$inner/Contents/Info.plist" CFBundleShortVersionString "$version"
has "$inner/Contents/Info.plist" LSUIElement true
[ -s "$inner/Contents/Resources/icon.icns" ] || no "the icon in the menu bar has no picture for the list of macOS"
answers() { cli status > "$tmp/status" 2>&1; }
events() { limit 30 osascript -e "tell application \"System Events\" to tell (first process whose unix id is $1) to $2"; }
opens "$app" -n
within 30 "the window" runs -ui
for _ in 1 2 3 4 5 6 7 8 9 10; do
  sleep 0.5
  gone d || no "a daemon runs before somebody wanted it"
done
if [ -e "$settings" ]; then no "there are settings before somebody wanted any"; fi
runs -ui || no "the window did not stay"
window=$(pgrep -f "$(ours -ui)")
events "$window" "set frontmost to true"
events "$window" "key code 48" # Tab: to the only button of the page
press() { events "$window" "key code 36"; sleep 1; runs d; } # Return
within 30 "the daemon after \"Go on\"" press
within 30 "an answer of the daemon" answers
cat "$tmp/status"
runs d || no "another daemon answered"
within 30 "the icon in the menu bar" runs -icon
ends -ui
answers || no "the daemon ended with its window"
# While the icon shows something, macOS must not take it for the app: then nobody could open Weave.
opens "$app"
within 30 "the window, beside the icon" runs -ui
# Hidden with Command-H, only macOS itself can bring it back. The entry must do what a double click does.
window=$(pgrep -f "$(ours -ui)") icon=$(pgrep -f "$(ours -icon)")
is() { [ "$(events "$window" "get {$1}")" = "$2" ]; }
within 20 "the window can be seen" is "visible, (count windows) > 0" "true, true"
events "$window" "set visible to false"
within 10 "the window hidden" is "visible, frontmost" "false, false"
events "$icon" 'click menu item "Open Weave" of menu 1 of menu bar item 1 of menu bar -1' > /dev/null
within 10 "the window in front after \"Open Weave\"" is "visible, frontmost" "true, true"
ends -ui
cli stop || no "the daemon does not end"
within 10 "the end of the daemon" gone d
within 10 "the end of the icon" gone -icon

echo "Started again, as after an update: the daemon comes by itself."
opens "$app" -n
within 30 "the window once more" runs -ui
within 30 "an answer of the daemon without a press" answers
ends -ui
cli stop || no "the daemon does not end once more"
within 10 "the end of the daemon once more" gone d
echo "ok: $image"
