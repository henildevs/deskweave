#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# apt-cached.sh <folder> <is it stored: true, or anything else> <package>...: installs packages on a machine of CI from a
# folder that `actions/cache` stores. If it is not stored yet, fetches them first. A look into the folder would not do:
# loading can stop in the middle.
set -euo pipefail
folder=$1 stored=$2
shift 2
sudo rm -f /var/lib/man-db/auto-update
mkdir -p "$folder/partial"
if [[ "$stored" != true ]]; then
  sudo apt-get update -o Acquire::Retries=3
  sudo apt-get install -y --download-only --no-install-recommends \
    -o Acquire::Retries=3 \
    -o Dpkg::Options::=--force-unsafe-io \
    -o Dir::Cache::archives="$folder" \
    "$@"
  sudo rm -rf "$folder/partial" "$folder/lock"
  sudo chown -R "$(id -u):$(id -g)" "$folder"
fi
sudo dpkg -i --force-unsafe-io "$folder"/*.deb
