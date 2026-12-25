#!/bin/bash
# Without arguments: builds Weave on this Mac and puts Weave.app into Applications, replacing an older one,
# also one that is still called Deskweave.app.
# Needs Apple's command line tools (`xcode-select --install`). Gets Rust from rustup.rs if it is missing.
#
# scripts/mac-app.sh image <folder for it> <folder with the programs> [<the same for the other processor>]
# makes the disk image that others download, and compiles nothing: from the four programs, and
# `licences.txt` in the first folder (ci.yml shows how to make them). scripts/try-mac-image.sh tries it.
#
# The signature is made without an Apple account, so macOS warns about an app that was downloaded.
set -euo pipefail
unset CDPATH

MAX_BYTES=4560000 # of the image, for each kind of processor. Raised only in a plan, like those of budget.sh

no() { echo "error: $*" >&2; exit 1; }
to="" folders=()
if [ $# -gt 0 ]; then
  if [ "$1" != image ] || [ $# -lt 3 ] || [ $# -gt 4 ]; then
    echo "Usage: $0 [image <folder for the image> <folder with the programs> [<the same for the other processor>]]" >&2
    exit 2
  fi
  mkdir -p "$2"
  to=$(cd "$2" && pwd)
  for folder in "${@:3}"; do folders+=("$(cd "$folder" && pwd)"); done
fi
cd "$(dirname "$0")/.."

name=$(sed -n 's/^ *"\(.*\)"$/\1/p' crates/deskweave-core/src/name.rs)
[ -n "$name" ] || no "no name found in name.rs"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml crates/deskweave/Cargo.toml | head -1)
[ -n "$version" ] || no "no version found in Cargo.toml"
id=io.github.henildevs.deskweave
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# With our certificate macOS knows the next version as the same app and keeps its permissions (docs/plan/18a-release.md).
# Only the release has it: MAC_CERTIFICATE (base64) and MAC_CERTIFICATE_PASSWORD. All else is signed "ad hoc".
# So `image` starts none of our programs: a library in them could look for the key. try-mac-image.sh does that later.
certificate=${MAC_CERTIFICATE:-} password=${MAC_CERTIFICATE_PASSWORD:-}
unset MAC_CERTIFICATE MAC_CERTIFICATE_PASSWORD
if [ -n "$certificate" ]; then
  [ -n "${CI:-}" ] || no "signing with the certificate changes the list of keychains, so only a machine of GitHub does it"
  lock=$(openssl rand -hex 16)
  base64 --decode <<< "$certificate" > "$tmp/sign.p12"
  security create-keychain -p "$lock" "$tmp/sign.keychain"
  security unlock-keychain -p "$lock" "$tmp/sign.keychain"
  security import "$tmp/sign.p12" -k "$tmp/sign.keychain" -P "$password" -T /usr/bin/codesign > /dev/null
  rm "$tmp/sign.p12"
  security set-key-partition-list -S apple-tool:,apple: -s -k "$lock" "$tmp/sign.keychain" > /dev/null
  security list-keychains -d user -s "$tmp/sign.keychain" login.keychain
fi

# bundle <folder> <name> <ID> <program> <the largest picture> [<more for Info.plist>]: what makes a folder an app.
bundle() {
  local to="$1/Contents" set size
  set=$(mktemp -d "$tmp/XXXXXX")/icon.iconset
  mkdir -p "$to/MacOS" "$to/Resources" "$set"
  for size in 16 32 128 256 512; do
    [ $size -le "$5" ] || break
    sips -z $size $size packaging/icon-mac.png --out "$set/icon_${size}x$size.png" > /dev/null
    sips -z $((2 * size)) $((2 * size)) packaging/icon-mac.png --out "$set/icon_${size}x$size@2x.png" > /dev/null
  done
  iconutil -c icns "$set" -o "$to/Resources/icon.icns"
  cat > "$to/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>$2</string>
<key>CFBundleIdentifier</key><string>$3</string>
<key>CFBundleExecutable</key><string>$4</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
${6:-}
</dict></plist>
P
  plutil -lint -s "$to/Info.plist"
}

# The hardened runtime keeps other programs from putting their code into this one, which may get the
# permission to control the Mac.
sign() {
  if [ -n "$certificate" ]; then
    codesign --force --options runtime --timestamp=none --keychain "$tmp/sign.keychain" -s "$name" "$1"
  else
    codesign --force --options runtime -s - "$1"
  fi
}

# make_app <Weave.app> <folder with the four programs>...: signed, with the icon and the licences.
make_app() {
  local app="$1" inner="$1/Contents/Helpers/$name Icon.app" program folder those to
  shift
  bundle "$app" "$name" "$id" deskweave-ui 512 "<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>$name finds and connects your other computers in your network.</string>"
  # The icon in the menu bar. Beside the others macOS would take it for the whole app, and called like the app
  # `open -a` would find it first (docs/plan/18b-mac-icon.md).
  bundle "$inner" "$name Icon" "$id.icon" deskweave-icon 32 "<key>LSUIElement</key><true/>"
  for program in deskweave deskweaved deskweave-ui deskweave-icon; do
    to="$app"
    if [ $program = deskweave-icon ]; then to="$inner"; fi
    those=()
    for folder in "$@"; do those+=("$folder/$program"); done
    lipo -create "${those[@]}" -output "$to/Contents/MacOS/$program"
    chmod 755 "$to/Contents/MacOS/$program"
  done
  { sed "s/@NAME@/$name/g" packaging/copyright; cat LICENSE; } > "$app/Contents/Resources/copyright.txt"
  cp crates/deskweave-ui/ui/font-license.txt "$app/Contents/Resources/"
  if [ -f "$1/licences.txt" ]; then cp "$1/licences.txt" "$app/Contents/Resources/"; fi
  # From the inside to the outside: each one covers what lies in it.
  sign "$inner"
  sign "$app/Contents/MacOS/deskweave"
  sign "$app/Contents/MacOS/deskweaved"
  sign "$app"
  if [ -n "$certificate" ]; then security delete-keychain "$tmp/sign.keychain"; fi
  codesign --verify --deep --strict "$app"
}

if [ -n "$to" ]; then
  scripts/check-licences.sh "${folders[0]}/licences.txt"
  grep -q '^  objc2-foundation [0-9]' "${folders[0]}/licences.txt" || no "licences.txt is not for a Mac"
  mkdir "$tmp/image"
  make_app "$tmp/image/$name.app" "${folders[@]}"
  kinds=$(lipo -archs "$tmp/image/$name.app/Contents/MacOS/deskweave-ui")
  ln -s /Applications "$tmp/image/Applications"
  # The look in Finder, see packaging/mac-image/layout.py. One picture file for both kinds of screens.
  cp packaging/mac-image/DS_Store "$tmp/image/.DS_Store"
  tiffutil -cathidpicheck packaging/mac-image/background.png packaging/mac-image/background@2x.png \
    -out "$tmp/image/.background.tiff" 2> /dev/null || no "tiffutil makes no picture"
  # On GitHub it is refused at times ("Resource busy"), because the system still looks at the new files.
  for try in 1 2 3 4 5; do
    if hdiutil create -quiet -ov -volname "$name" -fs HFS+ -format ULMO -srcfolder "$tmp/image" "$tmp/new.dmg"; then break; fi
    [ "$try" != 5 ] || no "hdiutil makes no image"
    sleep 3
  done
  bytes=$(stat -f %z "$tmp/new.dmg")
  max=$((MAX_BYTES * $(wc -w <<< "$kinds")))
  echo "$name $version for $kinds: $bytes bytes, limit $max"
  [ "$bytes" -le "$max" ] || no "the image is over its limit"
  file=deskweave-mac-universal.dmg
  if [ ${#folders[@]} = 1 ]; then file="deskweave-mac-$kinds.dmg"; fi
  mv "$tmp/new.dmg" "$to/$file"
  exit
fi

to=/Applications
[ -w "$to" ] || to="$HOME/Applications"
ours() { [ "$(plutil -extract CFBundleIdentifier raw "$1/Contents/Info.plist" 2> /dev/null)" = "$id" ]; }
no_other() {
  if [ -e "$to/$name.app" ] || [ -L "$to/$name.app" ]; then
    ours "$to/$name.app" && return
    echo "$to/$name.app is another program with the same name. Rename it, then run this again." >&2
    exit 1
  fi
}
no_other

# In front, and rustup, not just any cargo: that of Homebrew does not read rust-toolchain.toml.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
if ! command -v rustup > /dev/null; then
  echo "Getting Rust from rustup.rs into your home folder."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y -q --no-modify-path --profile minimal --default-toolchain none
fi
# The rustup of Homebrew has its cargo in another folder.
cargo=$(rustup which cargo)
export PATH="${cargo%/*}:$PATH"

# Whatever cargo's settings on this Mac say: the programs land here, they are the ones just built, and
# they do not carry the name of this home folder.
export CARGO_TARGET_DIR="$PWD/target" CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/home"
unset CARGO_BUILD_TARGET
rm -f target/release/{deskweave,deskweaved,deskweave-icon} target/window/deskweave-ui

echo "Building $name. The first time takes several minutes."
cargo build -p deskweave --release --locked
# `strip` below keeps what the window needs, so cargo must not strip it.
CARGO_PROFILE_WINDOW_STRIP=none cargo build -p deskweave-ui --profile window --locked

mkdir "$tmp/programs"
cp target/release/{deskweave,deskweaved,deskweave-icon} target/window/deskweave-ui "$tmp/programs/"
strip -x "$tmp/programs/deskweave-ui"
app="$tmp/$name.app"
make_app "$app" "$tmp/programs"

mkdir -p "$to"
new="$to/.$name-new.app"  # a copy that breaks off leaves the old app as it is
rm -rf "$new"
ditto "$app" "$new"
no_other  # building took minutes
pkill -x -U "$UID" 'deskweave-ui|deskweaved' || true  # wherever it was started from; the icon goes with the daemon
for _ in 1 2 3 4 5 6 7 8 9 10; do
  pgrep -x -U "$UID" 'deskweave-ui|deskweaved' > /dev/null || break
  sleep 0.5
done
if pgrep -x -U "$UID" 'deskweave-ui|deskweaved'; then
  echo "An older version does not end (its number is above). Quit it, then run this again." >&2
  exit 1
fi
rm -rf "$to/$name.app"
mv "$new" "$to/$name.app"
if ours "$to/Deskweave.app"; then
  rm -rf "$to/Deskweave.app"
  echo "Removed: $to/Deskweave.app, the same program under its old name."
  echo "If it started when you log in, turn that on once more in the settings of $name."
fi
echo "Done: $to/$name.app"
[ -n "${CI:-}" ] || open "$to/$name.app"
