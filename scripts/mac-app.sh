#!/bin/bash
# Builds Deskweave on this Mac and puts Deskweave.app into Applications, replacing an older one.
# Needs Apple's command line tools (`xcode-select --install`). Gets Rust from rustup.rs if it is missing.
# The signature is made on this Mac, without an Apple account: such an app is for this Mac only.
set -euo pipefail
unset CDPATH
cd "$(dirname "$0")/.."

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

echo "Building Deskweave. The first time takes several minutes."
cargo build -p deskweave --release --locked
# `strip` below keeps what the window needs, so cargo must not strip it.
CARGO_PROFILE_WINDOW_STRIP=none cargo build -p deskweave-ui --profile window --locked

app=target/mac-app/Deskweave.app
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
<key>CFBundleName</key><string>Deskweave</string>
<key>CFBundleIdentifier</key><string>io.github.henildevs.deskweave</string>
<key>CFBundleExecutable</key><string>deskweave-ui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Deskweave finds and connects your other computers in your network.</string>
</dict></plist>
P
plutil -lint -s "$app/Contents/Info.plist"
# The hardened runtime keeps other programs from putting their code into this one, which may get the
# permission to control the Mac.
codesign --force --deep --options runtime -s - "$app"
codesign --verify --deep --strict "$app"

to=/Applications
[ -w "$to" ] || to="$HOME/Applications"
mkdir -p "$to"
new="$to/.Deskweave-new.app"  # a copy that breaks off leaves the old app as it is
rm -rf "$new"
ditto "$app" "$new"
pkill -x -U "$UID" 'deskweave-ui|deskweaved' || true  # wherever it was started from
for _ in 1 2 3 4 5 6 7 8 9 10; do
  pgrep -x -U "$UID" 'deskweave-ui|deskweaved' > /dev/null || break
  sleep 0.5
done
if pgrep -x -U "$UID" 'deskweave-ui|deskweaved'; then
  echo "An older Deskweave does not end (its number is above). Quit it, then run this again." >&2
  exit 1
fi
rm -rf "$to/Deskweave.app"
mv "$new" "$to/Deskweave.app"
echo "Done: $to/Deskweave.app"
[ -n "${CI:-}" ] || open "$to/Deskweave.app"
