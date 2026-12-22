#!/usr/bin/env bash
# Runs the tests of the workspace like `cargo test`, but several test programs at a time: most of
# them wait much longer than they compute. Two run alone: `files` measures the threads and the memory
# of a daemon that is busy, and `network` changes the addresses of this computer, after which every
# daemon announces itself again. The output is printed at the end, also when the run is stopped.
# For that a CI step must `exec` this script: GitHub tells only the first process of a step to stop.
set -euo pipefail

OUT="$(mktemp -d)"
export OUT
finish() {
  cat "$OUT"/*.out || true
  if [[ -e "${OUT}/failed" ]]; then echo "failed: $(tr '\n' ' ' < "${OUT}/failed")" >&2; fi
  rm -rf "$OUT"
}
trap finish EXIT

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

ALONE='/(files|network)-[^/]*$'
grep -E "$ALONE" "${OUT}/programs" | at_a_time 1
grep -vE "$ALONE" "${OUT}/programs" | at_a_time 4

cargo test --workspace --locked --doc
[[ ! -e "${OUT}/failed" ]]
