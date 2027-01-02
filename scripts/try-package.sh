#!/bin/bash
# Installs a package in a clean container, starts what is in it, updates it while it runs, and removes it.
# Needs Docker. Only the first installing needs the internet. Then the container loses its network, before
# anything of ours starts: the daemon announces itself, and must not be seen outside.
# shellcheck disable=SC2016 # what stands in single quotes is read by a shell or a program in the container
set -euo pipefail
unset CDPATH

if [ $# -ne 3 ]; then
  echo "Usage: $0 <image, like debian:13> <folder with the packages> <folder with the same in a higher version>" >&2
  exit 2
fi
image=$1
old=$(realpath -e "$2")
new=$(realpath -e "$3")
name=$(sed -n 's/^ *"\(.*\)"$/\1/p' "$(dirname "$0")/../crates/deskweave-core/src/name.rs")
file=deskweave-linux-x86_64

# The commands that a user of this system would type, and what this test needs itself.
case "$image" in
  ubuntu:* | debian:*)
    install=(apt-get install -yq --no-install-recommends -o Acquire::Retries=3)
    update=("${install[@]}" "/new/$file.deb") remove=(apt-get remove -yq deskweave)
    tools=(xvfb x11-utils xdotool desktop-file-utils appstream) file=$file.deb
    version=(dpkg-query -W -f '${Version}' deskweave) list=(dpkg-query -L deskweave) ;;
  fedora:*)
    # A server that sends less than 100 kB/s for 10 s is left for the next one. With dnf's own 1 kB/s, a slow one took all the time.
    install=(dnf install -yq --setopt=install_weak_deps=False --setopt=tsflags= --setopt=timeout=10 --setopt=minrate=100k)
    update=("${install[@]}" --disablerepo=* "/new/$file.rpm") remove=(dnf remove -yq --disablerepo=* deskweave)
    tools=(xorg-x11-server-Xvfb xwininfo xdotool desktop-file-utils appstream) file=$file.rpm
    version=(rpm -q --qf '%{VERSION}' deskweave) list=(rpm -ql deskweave) ;;
  opensuse/*)
    install=(zypper -nq --no-gpg-checks install --allow-unsigned-rpm --no-recommends)
    update=(zypper -nq --no-refresh --no-gpg-checks install --allow-unsigned-rpm "/new/$file.rpm")
    remove=(zypper -nq --no-refresh remove deskweave)
    tools=(xorg-x11-server-Xvfb xwininfo xdotool desktop-file-utils AppStream) file=$file.rpm
    version=(rpm -q --qf '%{VERSION}' deskweave) list=(rpm -ql deskweave) ;;
  *) echo "error: this script does not know how to install a package in $image" >&2; exit 2 ;;
esac

box="" other="" now="starting the container"
finish() {
  code=$?
  if [ "$code" != 0 ]; then
    echo "FAILED on $image, while $now (code $code)" >&2
    if [ -n "$box" ]; then
      echo "--- what runs there: number, user, program" >&2
      programs >&2 || true
      timeout 20 docker exec "$box" sh -c 'tail -n 30 /tmp/*.log' >&2 || true
    fi
  fi
  for id in $other $box; do timeout 60 docker rm -f "$id" > /dev/null || true; done
}
trap finish EXIT
step() { now=$1; echo "$image: $now"; }
no() { echo "error: $*" >&2; exit 1; }

as_root() { timeout 400 docker exec "$box" "$@"; }
as() { # as <number of a user> <command...>. The numbers need no entry in /etc/passwd.
  local user=$1
  shift
  timeout 30 docker exec -u "$user:$user" -e "HOME=/home/$user" -e "XDG_RUNTIME_DIR=/run/user/$user" -e DISPLAY=:9 "$box" "$@"
}
start() { as "$1" sh -c "exec '$2' > /tmp/$1.log 2>&1 &"; }
wait_for() { # wait_for <what> <command...>: at most 30 s
  local what=$1 end=$((SECONDS + 30))
  shift
  until "$@" > /dev/null 2>&1; do
    [ "$SECONDS" -lt "$end" ] || no "no $what after 30 s"
    sleep 0.3
  done
}
programs() { # number, user and path of each program with our name
  as_root sh -c 'for p in /proc/[0-9]*; do
    exe=$(readlink "$p/exe") && echo "${p#/proc/} $(stat -c %u "$p") $exe"; done 2> /dev/null' | grep deskweave | sort -n
}
window() { as 1000 xwininfo -root -tree | grep "\"$name\": (\".*\" \"deskweave\")"; }
answers() { as "$1" /usr/bin/deskweave status "${@:2}"; }
all_run() { [ "$(programs | grep -c ' /usr/bin/deskweaved$')" = 3 ]; }
homes() { # openSUSE's image has no `find`
  as_root bash -c 'shopt -s globstar dotglob; for f in /home/**; do [ ! -f "$f" ] || sha256sum "$f"; done'
}

step "getting the image"
# At most 310 s, so that this message comes before the 10 minutes are over that ci.yml gives.
for try in 1 2 3; do
  timeout 100 docker pull -q "$image" > /dev/null && break
  [ "$try" -lt 3 ] || no "three tries of at most 100 s, and still no image. Nothing of ours was tried yet"
  sleep 5
done

step "installing"
# The time limit of `sleep` ends the container, too, if this script is killed.
box=$(timeout 60 docker run -d --rm --init --cap-add SYS_PTRACE -v "$old:/old:ro" -v "$new:/new:ro" "$image" sleep 1800)
case "$image" in ubuntu:* | debian:*) as_root apt-get update -qq -o Acquire::Retries=3 ;; esac
as_root "${install[@]}" "/old/$file" > /dev/null
its=$(as_root "${version[@]}")
for program in deskweave deskweaved deskweave-ui; do
  rights=$(as_root stat -c '%a %U %G' "/usr/bin/$program")
  [ "$rights" = "755 root root" ] || no "/usr/bin/$program has the rights $rights"
done
says=$(as_root deskweave --version)
[ "$says" = "deskweave $its" ] || no "the package is version $its, and the program says \"$says\""

step "looking for the libraries that the window loads while it runs"
# Now, because the tools below bring some of them along.
libraries=$(as_root grep -aohE 'lib[A-Za-z0-9_-]+\.so\.[0-9]+' /usr/bin/deskweave-ui /usr/bin/deskweaved | sort -u)
[ "$(wc -l <<< "$libraries")" -gt 5 ] || no "found only these names in the programs: $libraries"
there=$(as_root ldconfig -p)
for library in $libraries; do
  grep -qF "$library " <<< "$there" || no "the package does not ask for $library"
done

step "getting the tools for the next checks"
# Not our package: a slow server gets three tries. The limit is inside, so that nothing goes on in the container.
for try in 1 2 3; do
  as_root timeout 120 "${install[@]}" "${tools[@]}" > /dev/null && break
  [ "$try" -lt 3 ] || no "three tries of at most 120 s, and still no tools. Our package was installed before"
  sleep 5
  # A try that was ended while it unpacked leaves dpkg unfinished, and then each later one would fail at once.
  case "$image" in ubuntu:* | debian:*) as_root timeout 60 dpkg --configure -a > /dev/null || true ;; esac
done

step "checking the entry in the list of programs"
as_root desktop-file-validate /usr/share/applications/deskweave.desktop
as_root appstreamcli validate --no-net /usr/share/metainfo/io.github.withweave.weave.metainfo.xml
as_root grep -q "<id>io.github.withweave.weave</id>" /usr/share/metainfo/io.github.withweave.weave.metainfo.xml || no "another ID of the app"
as_root grep -qx "Name=$name" /usr/share/applications/deskweave.desktop || no "it does not say $name"
entry() { as_root sed -n "s/^$1=//p" /usr/share/applications/deskweave.desktop; }
icon=/usr/share/icons/hicolor/512x512/apps/$(entry Icon).png
as_root test -s "$icon" || no "there is no $icon, or it is empty"

step "starting"
timeout 60 docker network disconnect bridge "$box"
[ -z "$(as_root sed 1d /proc/net/route)" ] || no "the container still has a network"
for user in 1000 1001 1002; do
  as_root install -d -m 700 -o "$user" -g "$user" "/home/$user" "/run/user/$user"
done
as_root sh -c 'Xvfb :9 -nolisten tcp > /tmp/xvfb.log 2>&1 &'
wait_for "display" as 1000 xwininfo -root
start 1000 "$(entry Exec)" # the window, and it starts the daemon
wait_for "window called $name with the ID of the desktop file" window
wait_for "answer of the daemon that the window started" answers 1000
start 1001 /usr/bin/deskweaved
wait_for "answer of the daemon of another user" answers 1001
# Somebody tried an older build of ours, from the own home folder.
as 1002 cp /usr/bin/deskweaved /home/1002/
start 1002 /home/1002/deskweaved
wait_for "answer of the copy in a home folder" answers 1002
# A container on this computer, with a program of the same name. Its files are its own.
other=$(timeout 60 docker run -d --rm --network none --pid "container:$box" "$image" \
  bash -c 'cp /bin/bash /usr/bin/deskweaved; mkfifo /wait; exec /usr/bin/deskweaved -c "read -r _ <> /wait"')
wait_for "program in the other container" all_run

step "updating while it runs"
before=$(programs)
as_root "${update[@]}" > /dev/null
[ "$(as_root "${version[@]}")" != "$its" ] || no "it is still version $its"
after=$(programs)
[ "${after// (deleted)/}" = "$before" ] || no "not the same programs run as before. Before: $before. Now: $after"
[ "$(grep -c ' (deleted)$' <<< "$after")" = 3 ] || no "the update did not replace the programs that run"
answers 1000 > /dev/null
window > /dev/null

# Only for a release: there the higher version is another build, and not the same programs in a new package.
newer=$(as_root deskweave --version)
if [ "$newer" != "$says" ]; then
  step "pressing \"Start again\" in the new window"
  as_root bash -c 'kill "$1"' - "$(programs | sed -n 's, 1000 /usr/bin/deskweave-ui .*,,p')"
  closed() { ! window; }
  wait_for "end of the old window" closed
  answers_as() { [ "deskweave $(answers 1000 --json | sed -n 's/.*"version": *"\([^"]*\)".*/\1/p')" = "$1" ]; }
  answers_as "$says" || no "the old daemon did not stay when its window closed"
  start 1000 "$(entry Exec)"
  wait_for "new window" window
  answers_as "$says" || no "it is not the old daemon that runs before the press"
  # With keys, wherever it stands: it is the first button of the page. This display has no window manager that gives the
  # keyboard to a window. Tab only once: the button after this one closes the app.
  keyboard() { as 1000 xdotool search --onlyvisible --name "^$name\$" windowfocus --sync key Tab; }
  wait_for "window that takes the keyboard" keyboard
  press() { as 1000 xdotool key Return; sleep 1; answers_as "$newer"; }
  wait_for "daemon of the new version" press
fi

step "removing while it runs"
files=$(as_root "${list[@]}")
[ "$(wc -l <<< "$files")" -gt 9 ] || no "the package has only these files: $files"
settings=$(homes)
[ "$(wc -l <<< "$settings")" -gt 5 ] || no "only these files in the home folders: $settings"
# The program for the picture of a screen, which no package has yet: another one stands in for it.
as_root cp /bin/bash /usr/bin/deskweave-media
as_root bash -c 'mkfifo /wait; exec /usr/bin/deskweave-media -c "read -r _ <> /wait" > /dev/null 2>&1 &'
picture() { programs | sed -n 's, 0 /usr/bin/deskweave-media$,,p'; }
looks() { [ -n "$(picture)" ]; }
wait_for "program for the picture of a screen" looks
as_root bash -c 'kill -STOP "$1"' - "$(picture)"
# One that hangs: it must be ended, too.
as_root bash -c 'kill -STOP "$1"' - "$(programs | sed -n 's, 1001 /usr/bin/.*,,p')"
as_root "${remove[@]}" > /dev/null
left=$(programs | cut -d " " -f 2-)
[ "$left" = "$(printf '%s\n' "1002 /home/1002/deskweaved" "0 /usr/bin/deskweaved")" ] ||
  no "only the copy in the home folder and the program of the other container should run, not: $left"
for path in $files; do
  as_root bash -c '[ ! -e "$1" ] || [ -d "$1" ]' - "$path" || no "$path is still there"
done
[ "$(homes)" = "$settings" ] || no "the files in the home folders have changed"
as_root "${version[@]}" > /dev/null 2>&1 && no "the package is still listed"
echo "$image: good"
