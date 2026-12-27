#!/usr/bin/env bash
# Draws on a display that nobody sees, and measures what sharing it costs. Usage: measure.sh <the built example `measure`> [size]
# It needs Xvfb, xterm, a monospaced font, xdotool and ffplay. Best in a container.
set -euo pipefail
measure="$(realpath "$1")"
size="${2:-1920x1080}"
width="${size%x*}" height="${size#*x}"
export DISPLAY=:77 SDL_VIDEODRIVER=x11 SDL_AUDIODRIVER=dummy
out="$(mktemp -d /tmp/dw-measure.XXXXXX)"
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$out"' EXIT
Xvfb "$DISPLAY" -screen 0 "${size}x24" -noreset > /dev/null 2>&1 &
until xdotool getmouselocation > /dev/null 2>&1; do sleep 0.1; done

# Program text in colours, with every line another one.
cat > "$out/text.py" << 'PY'
import random, sys, time
dice = random.Random(5)
words = "let match return state picture number window changed offset while screen buffer tile width".split()
def line(n):
    parts = [f"\033[{dice.choice((31, 32, 33, 34, 35, 36, 39))}m{dice.choice(words)}\033[0m" for _ in range(dice.randint(2, 18))]
    return f"\033[90m{n:5}\033[0m {'    ' * dice.randint(0, 3)}{' '.join(parts)}"
number = 0
def lines(count):
    global number
    for _ in range(count):
        number += 1
        print(line(number), end="\r\n")
    sys.stdout.flush()
lines(120)
if sys.argv[1] == "type":
    print("\033[10A", end="")
while True:
    if sys.argv[1] == "scroll":
        lines(3)
    elif sys.argv[1] == "type":
        print(dice.choice("abcdefgh   "), end="", flush=True)
    time.sleep(1 / 30)
PY

terminal() {  # terminal <what> <width> <height> <place>
  xterm -fa Monospace -fs 11 -b 0 +sb -bg white -fg black -geometry "$2x$3$4" -e python3 "$out/text.py" "$1" &
  drawing="$!"
}
try() {  # try <name> [program]
  sleep 2
  echo "$1: $("$measure" 5 30)"
  [[ -z "${VIEW:-}" ]] || echo "$1, with the view: $("$measure" 5 30 view)"
  if [[ -n "${drawing:-}" ]]; then
    kill "$drawing"
    wait "$drawing" 2>/dev/null || true
    drawing=""
  fi
}
# Each letter needs 9 x 18 pixels. The last line has to be on the screen.
terminal rest $((width / 9)) $((height / 18 - 1)) +0+0
try rest
terminal type $((width / 9)) $((height / 18 - 1)) +0+0
try typing
terminal scroll $((width / 9)) $((height / 18 - 1)) +0+0
try scrolling
terminal rest $((width / 9)) $((height / 18 - 1)) +0+0
back="$drawing"
sleep 1
terminal rest 90 35 +50+50
sleep 1
window="$(xdotool search --onlyvisible --class xterm | tail -n 1)"
move() {
  local at=0
  while xdotool windowmove "$window" $((50 + at * 7 % (width / 2))) $((50 + at * 3 % 300)); do
    at=$((at + 1))
    sleep 0.03
  done 2> /dev/null
}
move &
mover="$!"
try "moving a window"
kill "$mover" 2>/dev/null || true
kill "$back"
video() {  # video <name> <size>
  ffplay -loglevel quiet -f lavfi -i "mandelbrot=size=$2:rate=30,noise=alls=8:allf=t" -left 200 -top 100 -noborder &
  drawing="$!"
  try "$1"
}
video "video, 800x600" 800x600
video "film, all of it" "$size"
