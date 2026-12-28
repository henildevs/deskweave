# What sharing the screen costs on Windows. Usage: measure.ps1 <the built example `measure`> [width] [height]
# It draws on the main display and sets its size, so only on a machine that nobody uses. It needs Python.
param([string] $measure, [int] $width = 1920, [int] $height = 1080)
$ErrorActionPreference = "Stop"
if (Get-Command Set-DisplayResolution -ErrorAction Ignore) { Set-DisplayResolution -Width $width -Height $height -Force | Out-Null }
$out = New-Item -ItemType Directory (Join-Path $env:TEMP "dw-measure-$PID")
# Program text in colours, with every line another one.
Set-Content "$out/text.py" @'
import ctypes, os, random, sys, time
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
        print(line(number))
    sys.stdout.flush()
what, full = sys.argv[1], sys.argv[2] == "full"
os.system("")  # colours
user, window = ctypes.windll.user32, ctypes.windll.kernel32.GetConsoleWindow()
front = ctypes.c_void_p(-1)
if full:
    user.ShowWindow(window, 3)
else:
    user.MoveWindow(window, 50, 50, 900, 650, True)
user.SetWindowPos(window, front, 0, 0, 0, 0, 3)
time.sleep(0.5)
print("\033[?25l", end="")
lines(120)
if what == "type":
    print("\033[10A", end="")
# Without a mouse Windows shows the pointer only if the keys can move it.
keys = (ctypes.c_uint32 * 7)(28, 0x43, 40, 10)
if what == "mouse":
    user.SystemParametersInfoW(0x37, 28, keys, 0)
at = 0
while True:
    if what == "scroll":
        lines(3)
    elif what == "type":
        print(dice.choice("abcdefgh   "), end="", flush=True)
    elif what == "move":
        at += 1
        user.SetWindowPos(window, front, 50 + at * 7 % 900, 50 + at * 3 % 300, 0, 0, 1)
    elif what == "mouse":
        at += 1
        user.SetCursorPos(100 + at * 9 % 1500, 100 + at * 4 % 700)
    time.sleep(1 / 30)
'@
function Start-Text($what, $size) {
    Start-Process -PassThru conhost.exe "python $out/text.py $what $size"
}
function Measure-It($name) {
    Start-Sleep 3
    Write-Output "${name}: $(& $measure 5 30)"
}
try {
    foreach ($what in @("rest", "type", "scroll", "mouse")) {
        $text = Start-Text $what full
        Measure-It $what
        taskkill /T /F /PID $text.Id | Out-Null
    }
    $back = Start-Text rest full
    Start-Sleep 1
    $text = Start-Text move small
    Measure-It "moving a window"
    foreach ($one in $back, $text) { taskkill /T /F /PID $one.Id | Out-Null }
} finally {
    Remove-Item -Recurse -Force $out
}
