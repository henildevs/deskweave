#!/usr/bin/env bash
# Runs the tests of the workspace like `cargo test`, but several test programs at a time: most of
# them wait much longer than they compute. `files` runs alone, as it measures the threads and the
# memory of a daemon that is busy. The output is printed when all are done.
set -euo pipefail

OUT="$(mktemp -d)"
export OUT
trap 'rm -rf "$OUT"' EXIT

# For each test program: the folder of its package, where `cargo test` starts it, a tab, the program.
cargo test --workspace --locked --no-run --message-format=json-render-diagnostics | python3 -c '
import json, os, sys
for message in map(json.loads, sys.stdin):
    if message.get("executable") and message["profile"]["test"]:
        print(os.path.dirname(message["manifest_path"]), message["executable"], sep="\t")
' > "${OUT}/programs"

run() {
  local name rc=0
  name="$(basename "$2")"
  cd "$1"
  "$2" --nocapture > "${OUT}/${name}.out" 2>&1 || rc=$?
  echo "=== ${name%-*}: exit code ${rc} ===" >> "${OUT}/${name}.out"
  if (( rc != 0 )); then echo "${name%-*}" >> "${OUT}/failed"; fi
}
export -f run
at_a_time() { tr '\t\n' '\0\0' | xargs -0 -n 2 -P "$1" bash -c 'run "$@"' _; }

grep '/files-[^/]*$' "${OUT}/programs" | at_a_time 1
grep -v '/files-[^/]*$' "${OUT}/programs" | at_a_time 4

cat "$OUT"/*.out
cargo test --workspace --locked --doc
if [[ -e "${OUT}/failed" ]]; then
  echo "failed: $(tr '\n' ' ' < "${OUT}/failed")" >&2
  exit 1
fi
