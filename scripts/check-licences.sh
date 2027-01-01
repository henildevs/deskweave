#!/bin/bash
# Stops if a licences.txt (ci.yml shows how it is made) misses the names of the authors of a library: most
# licences ask for them. package-linux.sh and mac-app.sh call it for what goes to others.
set -euo pipefail

[ $# = 1 ] || { echo "Usage: $0 <licences.txt>" >&2; exit 2; }
no() { echo "error: $*" >&2; exit 1; }
grep -q '^=== Licence: ' "$1" || no "$1 is not made with packaging/licences.hbs"
# A licence with a blank where its authors belong. These libraries have no file that names them (looked up by
# hand), so their line must. For every other one there is a file, and about.toml has to point to it.
known='lyon_(algorithms|extra|geom|path)|taffy|vtable(-macro)?|const-field-offset(-macro)?|block2|dispatch2?|objc-sys|objc2(-encode)?'
# Only for the Mac: neither a file nor a name in the line. A sentence at the beginning names their author.
apple='objc2-(app-kit|foundation|quartz-core|io-surface|core-(foundation|graphics|media|text|video)|screen-capture-kit)'
# Only for Windows: all have a file with one and the same line, which `cargo about` does not find. The same sentence.
microsoft='windows([_-][a-z0-9_-]+)?'
nameless=$(awk '/^=== Licence: / { users = ""; head = 1; next }
  head && /^  / { users = users $0 "\n"; next }
  { head = 0 }
  /Copyright \(c\) </ { printf "%s", users }' "$1" | grep -vE "^  (($known) .* by .|($apple|$microsoft) )" || true)
[ -z "$nameless" ] || no "$1 does not name the authors of these, see packaging/about.toml:"$'\n'"$nameless"
# These have a licence without any line for names, and the names in a second file; or the sentence.
while IFS='|' read -r library line; do
  ! grep -qE "^  $library [0-9]" "$1" || grep -q "^$line" "$1" || no "$1 misses \"$line\" for $library, see packaging/"
done <<'NAMES'
siphasher|Copyright 2016-2026 Frank Denis
parking|Copyright 2014-2020 The Rust Project Developers
objc2-foundation|The libraries whose names begin with "objc2" are by Mads Marquart
windows-link|The libraries whose names begin with "windows" are Copyright (c) Microsoft Corporation
NAMES
