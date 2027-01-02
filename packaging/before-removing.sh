# shellcheck shell=dash
# Ends the window, the daemon and the picture of a screen of every user: a program that can use the mouse
# must not go on after somebody removed it. This runs as root, so it ends only what is surely ours: the
# program that a process runs must be one of these three, exactly. After an update "(deleted)" stands behind
# the old one. A copy in somebody's home folder goes on.
send() { # send <signal>: to all of them. False if there is none.
  found=1
  for process in /proc/[0-9]*; do
    program=$(readlink "$process/exe" 2> /dev/null) || continue
    case "${program% (deleted)}" in
      /usr/bin/deskweaved | /usr/bin/deskweave-ui | /usr/bin/deskweave-media) ;;
      *) continue ;;
    esac
    # Another root folder: it belongs to a container, whose programs can be seen from here.
    [ "$process/root/" -ef / ] || continue
    kill -s "$1" "${process#/proc/}" 2> /dev/null && found=0
  done
  return "$found"
}
if send TERM; then
  # They have five seconds to give back keys that are held down, and to close files.
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    send 0 || exit 0
    sleep 0.25
  done
  send KILL
fi
exit 0
