#!/bin/bash
# Builds Weave on this Mac and puts Weave.app into Applications, replacing an older one, also one that is
# still called Deskweave.app.
# Needs Apple's command line tools (`xcode-select --install`). Gets Rust from rustup.rs if it is missing.
# The signature is made on this Mac, without an Apple account: such an app is for this Mac only.
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/.."

name=$(sed -n 's/^ *"\(.*\)"$/\1/p' crates/deskweave-core/src/name.rs)
[ -n "$name" ] || { echo "No name found in name.rs." >&2; exit 1; }
id=io.github.henildevs.deskweave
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

export PATH="$PATH:$HOME/.cargo/bin"
if ! command -v cargo > /dev/null; then
  echo "Rust is missing: getting it from rustup.rs into your home folder."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y -q --no-modify-path --profile minimal --default-toolchain none
fi

# Whatever cargo's settings on this Mac say: the programs land here, they are the ones just built, and
# they do not carry the name of this home folder.
export CARGO_TARGET_DIR="$PWD/target" CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/home"
unset CARGO_BUILD_TARGET
rm -f target/release/deskweave target/release/deskweaved target/window/deskweave-ui

echo "Building $name. The first time takes several minutes."
cargo build -p deskweave --release --locked
# `strip` below keeps what the window needs, so cargo must not strip it.
CARGO_PROFILE_WINDOW_STRIP=none cargo build -p deskweave-ui --profile window --locked

app="target/mac-app/$name.app"
rm -rf target/mac-app
mkdir -p "$app/Contents/MacOS"
cp target/release/deskweave target/release/deskweaved target/window/deskweave-ui "$app/Contents/MacOS/"
strip -x "$app/Contents/MacOS/deskweave-ui"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml crates/deskweave/Cargo.toml | head -1)
[ -n "$version" ] || { echo "No version found in Cargo.toml." >&2; exit 1; }
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleExecutable</key><string>deskweave-ui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>$name finds and connects your other computers in your network.</string>
</dict></plist>
P
plutil -lint -s "$app/Contents/Info.plist"
# The hardened runtime keeps other programs from putting their code into this one, which may get the
# permission to control the Mac.
codesign --force --deep --options runtime -s - "$app"
codesign --verify --deep --strict "$app"

mkdir -p "$to"
new="$to/.$name-new.app"  # a copy that breaks off leaves the old app as it is
rm -rf "$new"
ditto "$app" "$new"
no_other  # building took minutes
pkill -x -U "$UID" 'deskweave-ui|deskweaved' || true  # wherever it was started from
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
