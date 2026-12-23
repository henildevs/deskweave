#!/bin/bash
# Makes deskweave-linux-x86_64.deb and .rpm from a folder with the three programs and `licences.txt` (ci.yml
# shows how to make them). Nothing is compiled here. The same input at the same commit gives the same packages.
# Needs dpkg-deb and rpmbuild (on Ubuntu the package `rpm`). Changes nothing but the second folder.
# shellcheck disable=SC2016 # what stands in single quotes goes into the scripts of the packages
set -euo pipefail
unset CDPATH
umask 022

MAX_BYTES=5500000 # each package. Raised only in a plan, like the limits of budget.sh

if [ $# -lt 2 ] || [ $# -gt 3 ]; then
  echo "Usage: $0 <folder with the programs> <folder for the packages> [version, only for trying an update]" >&2
  exit 2
fi
from=$(realpath -e "$1")
mkdir -p "$2"
to=$(realpath -e "$2")
cd "$(dirname "$0")/.."

no() { echo "error: $*" >&2; exit 1; }
name=$(sed -n 's/^ *"\(.*\)"$/\1/p' crates/deskweave-core/src/name.rs)
[ -n "$name" ] || no "no name found in name.rs"
! grep -rIn "$name" packaging || no "the name is typed above, use @NAME@"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
for program in deskweave deskweaved; do
  its=$("$from/$program" --version)
  [ "$its" = "$program $version" ] || no "$from/$program says \"$its\", and Cargo.toml says \"$version\""
done
# A licence with a blank where its authors belong. These libraries have no file that names them (looked up by
# hand), so their line must. For every other one there is a file, and about.toml has to point to it.
known='lyon_(algorithms|extra|geom|path)|taffy|vtable(-macro)?|const-field-offset(-macro)?'
nameless=$(awk '/^=== Licence: / { users = ""; head = 1; next }
  head && /^  / { users = users $0 "\n"; next }
  { head = 0 }
  /Copyright \(c\) </ { printf "%s", users }' "$from/licences.txt" | grep -vE "^  ($known) .* by ." || true)
[ -z "$nameless" ] || no "licences.txt does not name the authors of these, see packaging/about.toml:"$'\n'"$nameless"
# These two have a licence without any line for names, and the names in a second file.
for who in "2016-2026 Frank Denis" "2014-2020 The Rust Project Developers"; do
  grep -q "^Copyright $who" "$from/licences.txt" || no "licences.txt misses \"$who\", see siphasher and parking in packaging/about.toml"
done
grep -q '^=== Licence: ' "$from/licences.txt" || no "licences.txt is not made with packaging/licences.hbs"
version=${3:-$version}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || no "\"$version\" is no version like 1.2.3, which both kinds of packages sort alike"
if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then SOURCE_DATE_EPOCH=$(git log -1 --format=%ct); fi
export SOURCE_DATE_EPOCH # both tools take it for all times in a package

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
root="$tmp/root"
fill() { sed -e "s/@NAME@/$name/g" -e "s/@VERSION@/$version/g" -e "s/@SIZE@/${size:-}/g" "packaging/$1"; }
put() { install -D -m "$1" "$2" "$root/$3"; }

for program in deskweave deskweaved deskweave-ui; do
  put 755 "$from/$program" "usr/bin/$program"
  # For trying an update: the rpm of openSUSE does not touch a file that is the same in both versions.
  if [ $# = 3 ]; then echo >> "$root/usr/bin/$program"; fi
done
fill deskweave.desktop > "$tmp/desktop"
put 644 "$tmp/desktop" usr/share/applications/deskweave.desktop
fill io.github.henildevs.deskweave.metainfo.xml > "$tmp/metainfo"
put 644 "$tmp/metainfo" usr/share/metainfo/io.github.henildevs.deskweave.metainfo.xml
put 644 packaging/icon.png usr/share/icons/hicolor/512x512/apps/deskweave.png
{ fill copyright; cat LICENSE; } > "$tmp/copyright"
put 644 "$tmp/copyright" usr/share/doc/deskweave/copyright
put 644 "$from/licences.txt" usr/share/doc/deskweave/licences.txt
put 644 crates/deskweave-ui/ui/font-license.txt usr/share/doc/deskweave/font-license.txt
size=$(find "$root" -type f -printf '%s\n' | awk '{ sum += $1 } END { print int(sum / 1024) + 1 }')

# rpm first: dpkg-deb wants a folder of its own beside the files. Without a "%%", rpm would read a "%" of the script.
{
  fill deskweave.spec
  echo '[ "$1" = 0 ] || exit 0 # an update'
  sed 's/%/%%/g' packaging/before-removing.sh
} > "$tmp/deskweave.spec"
rpmbuild -bb --quiet --target x86_64-linux --define "_topdir $tmp/rpm" --define "root $root" \
  --define "_buildhost localhost" --define "use_source_date_epoch_as_buildtime 1" \
  --define "clamp_mtime_to_source_date_epoch 1" --define "_binary_payload w9.xzdio" "$tmp/deskweave.spec"

mkdir "$root/DEBIAN"
fill control > "$root/DEBIAN/control"
{
  echo '#!/bin/sh'
  echo '[ "$1" = remove ] || exit 0 # an update'
  cat packaging/before-removing.sh
} > "$root/DEBIAN/prerm"
chmod 755 "$root/DEBIAN/prerm"
find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
# One thread, or the result would depend on the computer. xz, because dpkg of an older Debian has no zstd.
dpkg-deb --root-owner-group -Zxz --threads-max=1 --build "$root" "$tmp/deskweave.deb" > /dev/null

mv "$tmp/rpm/RPMS/x86_64/deskweave-$version-1.x86_64.rpm" "$tmp/deskweave.rpm"
for kind in deb rpm; do
  bytes=$(stat -c %s "$tmp/deskweave.$kind")
  echo ".$kind $version: $bytes bytes, limit $MAX_BYTES"
  [ "$bytes" -le "$MAX_BYTES" ] || no "the .$kind is over its limit"
done
for kind in deb rpm; do mv "$tmp/deskweave.$kind" "$to/deskweave-linux-x86_64.$kind"; done
