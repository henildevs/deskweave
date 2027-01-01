#!/usr/bin/env bash
# What sharing the screen costs on a Mac. Usage: measure-mac.sh <the built example `measure`>
# It covers the main display, so only on a machine that nobody uses, and `measure` needs the permission to film.
set -euo pipefail
measure="$(realpath "$1")"
here="$(cd "$(dirname "$0")" && pwd)"
out="$(mktemp -d /tmp/dw-measure.XXXXXX)"
trap 'kill $(jobs -p) 2> /dev/null || true; rm -rf "$out"' EXIT
clang -fobjc-arc -framework AppKit "$here/measure-mac.m" -o "$out/draw"

cat > "$out/mouse.py" << 'PY'
import ctypes, time
class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
quartz = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
quartz.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, Point, ctypes.c_uint32]
quartz.CGEventCreateMouseEvent.restype = ctypes.c_void_p
quartz.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
at = 0
while True:
    at += 1
    quartz.CGEventPost(0, quartz.CGEventCreateMouseEvent(None, 5, Point(100 + at * 9 % 1500, 100 + at * 4 % 700), 0))
    time.sleep(1 / 60)
PY

try() {  # try <name> <what to draw> [with the mouse]
  "$out/draw" "$2" &
  [[ -z "${3:-}" ]] || exec python3 "$out/mouse.py" &
  sleep 4
  echo "$1: $("$measure" 5 30)"
  [[ -z "${VIEW:-}" ]] || echo "$1, with the view: $("$measure" 5 30 view)"
  [[ -z "${SHOTS:-}" ]] || screencapture -x "$SHOTS/$2.png"
  kill $(jobs -p) 2> /dev/null || true
  wait 2> /dev/null || true
}
try rest rest
try "only the mouse" rest mouse
try typing type
try scrolling scroll
try "moving a window" move
