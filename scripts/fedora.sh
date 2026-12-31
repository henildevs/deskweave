# shellcheck shell=bash
# Sourced by the tests that need the newest desktops. They run in a container with Fedora 45, which has the newest ones of all
# distributions, and the packages are always the newest ones. The image is always the same one, as it runs with all rights.

# Docker's own images once more, at Amazon, with the same digests. The old ones stay there; quay.io drops Fedora's after a day.
SECOND=public.ecr.aws/docker/library

# in_fedora <folder of the programs> <args...>: this script again, in the container, where the folder is /weave
in_fedora() {
  local one=${IMAGE:-fedora@sha256:a7d72ba2745b100a3351087472e5ee7b2450af7cf331e7673007e3817612839c} image scripts
  for image in "$one" "$one" "$SECOND/$one"; do
    if timeout 120 docker pull -q "$image"; then break; fi
  done
  scripts="$(cd "$(dirname "$0")" && pwd)"
  exec docker run --rm --init --privileged --shm-size 1g -v "$(cd "$1" && pwd):/weave:ro" -v "$scripts:/scripts:ro" ${REPO:+-v "$REPO:$REPO:ro"} ${DEVICES:+-v "$DEVICES:$DEVICES:ro"} \
    "$image" timeout --kill-after 10 "${LIMIT:-420}" bash "/scripts/$(basename "$0")" inside "${@:2}"
}

dnf_install() {
  timeout 100 dnf -qy "$@" --setopt=install_weak_deps=False --setopt=retries=10 --setopt=max_parallel_downloads=20 > /tmp/dnf.log 2>&1
}
# The third try does without the list of mirrors. Without its desktop a test fails.
install() {
  dnf_install install "$@" || dnf_install --refresh install "$@" || {
    find /usr/share/dnf5/repos.d /etc/yum.repos.d -name 'fedora*.repo' -exec \
      sed -i 's/^metalink=/#&/; s|^#baseurl=http://download.example/|baseurl=https://dl.fedoraproject.org/|' {} + 2> /dev/null
    dnf_install --refresh --disable-repo='*openh264' install "$@"
  } || { tail /tmp/dnf.log; exit 1; }
}
