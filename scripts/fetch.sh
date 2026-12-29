#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Fetches everything that Cargo needs, with a limit. A machine with a broken network connects and then hears nothing. Cargo
# starts `git` for a dependency from a repository, and that waits there until the whole job is over: CARGO_HTTP_TIMEOUT
# counts only for what Cargo fetches itself. After this it does not use the network any more.
# FETCH_LIMIT: seconds for each of the three tries. Without anything in the cache it takes about 25 s.
set -euo pipefail

export CARGO_NET_GIT_FETCH_WITH_CLI=false
for try in 1 2 3; do
  # macOS has no `timeout`. The alarm stays when Cargo takes over the process. Without `git` nobody else stays behind.
  if perl -e 'alarm shift; exec @ARGV; exit 1' "${FETCH_LIMIT:-90}" cargo fetch --locked; then
    echo "CARGO_NET_OFFLINE=true" >> "${GITHUB_ENV:-/dev/null}"
    exit
  fi
  echo "Try $try of 3 failed, or took longer than ${FETCH_LIMIT:-90} s." >&2
done
exit 1
