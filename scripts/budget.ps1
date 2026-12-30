# Measures the release programs on Windows against the budgets, like budget.sh: budget.ps1 <target-dir> [-Window]
# -Window: the window, with the daemon beside it that it starts.
param([Parameter(Mandatory)][string] $Target, [switch] $Window)
$ErrorActionPreference = 'Stop'
$daemon, $command = 'deskweaved', 'deskweave' | ForEach-Object { (Resolve-Path "$Target/$_.exe").Path }

# For any other kind than 2, Windows opens a black console.
$programs = $Window ? @((Resolve-Path "$Target/deskweave-ui.exe").Path, $daemon) : @($daemon)
foreach ($file in $programs) {
    $bytes = [IO.File]::ReadAllBytes($file)
    $kind = [BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 0x3c) + 0x5c)
    if ($kind -ne 2) { throw "$file opens a console" }
}

# They have to start on a computer without the part of the C runtime that Windows does not have.
foreach ($file in $programs + $command) {
    $needs = [regex]::Matches([Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file)), '(?i)[\w-]+\.dll').Value | Sort-Object -Unique
    "$(Split-Path -Leaf $file) names: $needs"
    if ($missing = $needs -match 'vcruntime|msvcp') { throw "$file needs $missing, which Windows does not have" }
}

$folder = Join-Path ([IO.Path]::GetTempPath()) "dwb-$PID"
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder } # of a run that failed
$folder = (New-Item -ItemType Directory $folder).FullName
$env:DESKWEAVE_DISCOVERY_TARGETS = ''

# In a folder with a wrong library for each one that Windows has: bound to one of them it does not start.
Copy-Item ($programs + $command) $folder
$names = (Get-ChildItem "$env:SystemRoot\System32\*" -Include *.dll, *.drv).Name
@('vcruntime140.dll') + $names | ForEach-Object { Copy-Item "$env:SystemRoot\System32\version.dll" "$folder\$_" }
$program = "$folder\$(Split-Path -Leaf $programs[0])"
$command = "$folder\deskweave.exe"

# Each daemon has its own folders. The one that is used also gets the commands.
function Use-Daemon($name) {
    foreach ($part in 'RUNTIME', 'CONFIG', 'DATA') { Set-Item "env:DESKWEAVE_${part}_DIR" "$folder\$name\$part" }
}
function Wait-Answer($text, $question) {
    foreach ($try in 1..100) {
        $answer = & $command $question 2>&1 | Out-String
        if (!$LASTEXITCODE -and $answer -match $text) { return }
        Start-Sleep -Milliseconds 100
    }
    throw "'$question' does not say '$text': $answer"
}
$processes = [ordered]@{}
function Start-Program($name, $port) {
    Use-Daemon $name
    $env:DESKWEAVE_UDP_PORT, $env:DESKWEAVE_MDNS_PORT = $port, ($port + 1)
    # How long Windows itself takes to launch a new file (0.2 to 1 s at times) is not ours to limit.
    $process = $processes[$name] = Start-Process $program -PassThru
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $null = $process.Handle # else Windows forgets the exit code
    # The title: the window library has an invisible window of its own, without one. And PowerShell takes even an
    # empty handle for true.
    while ($Window -and !$process.MainWindowTitle) {
        if ($clock.Elapsed.TotalSeconds -gt 20) { throw 'no window' }
        Start-Sleep -Milliseconds 10
        $process.Refresh()
    }
    $clock.ElapsedMilliseconds
    Wait-Answer '' 'status'
}
try {
    if ($Window) {
        # Not its very first start: then it waits for "Go on" before the service comes (try-windows.ps1 looks at that).
        $config = (New-Item -ItemType Directory "$folder\idle\CONFIG").FullName
        '{}' | Set-Content "$config\config.json"
    }
    $start = Start-Program idle 17160
    if (!$Window) {
        # Windows' own libraries for the icon cost memory, but only with the icon on: that is the first one.
        foreach ($name in 'off', 'files', 'clipboard', 'driven', 'drives') {
            $config = (New-Item -ItemType Directory "$folder\$name\CONFIG").FullName
            '{ "icon": false }' | Set-Content "$config\config.json"
        }
        $null = Start-Program off 17180
        # The last four may receive files from the first one, use its clipboard, be driven by it or drive it, and it never connects. Without
        # such a device they would be as light as the one with the icon off.
        $id = [regex]::Match((Get-Content -Raw "$folder\idle\DATA\deskweaved.log"), 'ready .* device=(\S+)').Groups[1].Value
        $may = [ordered]@{ files = 'files-receive', 'files-send'; clipboard = 'clipboard', 'clipboard-images'; driven = @('kvm-receive'); drives = @('kvm-send') }
        foreach ($name in $may.Keys) {
            $trusted = (New-Item -ItemType Directory "$folder\$name\DATA\trusted").FullName
            @{
                deviceId = $id; deviceName = 'Away'; deviceType = 'laptop'; protocolVersion = 8; pairedAt = 1
                certificate = [IO.File]::ReadAllText("$folder\idle\DATA\identity\cert.pem"); allow = $may[$name]
            } | ConvertTo-Json | Set-Content "$trusted\$id.json"
        }
        $null = Start-Program files 17170
        Wait-Answer 'receive: on' 'files'
        $null = Start-Program clipboard 17190
        Wait-Answer 'sync on, .* backend windows' 'clipboard'
        $null = Start-Program driven 17200
        Wait-Answer 'receive on, backend windows' 'kvm'
        $null = Start-Program drives 17210
        $null = & $command kvm place $id right
        Wait-Answer 'send on, capture windows' 'kvm'
    }
    Start-Sleep 10
    # Windows counts this time in ticks of 16 ms: wake-ups shorter than that can be missed.
    $before = @{}
    foreach ($name in $processes.Keys) {
        $processes[$name].Refresh()
        $before[$name] = $processes[$name].TotalProcessorTime.TotalMilliseconds
    }
    Start-Sleep 30
    $rows = $Window ? @(
        @('`deskweave-ui` file size', (Get-Item $program).Length, 5427200, 'bytes'),
        @('Window: time until it shows', $start, 250, 'ms')
    ) : @(
        # 2650112 until plan 23a: the number is checked with a PAKE, which needs the arithmetic of a curve. 2662400 until plan
        # 23b: one computer chooses for both. With room for 23e.
        @('`deskweaved` file size', (Get-Item $daemon).Length, 2695168, 'bytes'),
        @('`deskweave` file size', (Get-Item $command).Length, 327680, 'bytes'),
        @('`deskweave-media` file size', (Get-Item "$Target/deskweave-media.exe").Length, 3500000, 'bytes')
    )
    foreach ($name in $processes.Keys) {
        $process = $processes[$name]
        $process.Refresh()
        # Downloads is known to a part of Windows (shell32) that takes memory of its own.
        $when, $cpu, $total, $own = 'idle', 20, 13312, 2432
        if ($name -eq 'off') { $when, $cpu, $total, $own = 'icon off', 20, 10240, 2048 }
        if ($name -eq 'files') { $when, $cpu, $total, $own = 'files for a device that is away', 20, 12928, 2304 }
        if ($name -eq 'clipboard') { $when, $cpu, $total, $own = 'clipboard for a device that is away', 20, 11392, 2176 }
        if ($name -eq 'driven') { $when, $cpu, $total, $own = 'be controlled by a device that is away', 20, 10624, 2048 }
        if ($name -eq 'drives') { $when, $cpu, $total, $own = 'control a device that is away', 20, 10624, 2048 }
        if ($Window) { $when, $cpu, $total, $own = 'window', 35, 26624, 7424 }
        $names = $process.Modules.ModuleName
        $late = ($names -match '^(user32|shell32|imm32)\.dll$' | Sort-Object) -join ' '
        $expected = @{ idle = '^imm32.dll shell32.dll user32.dll$'; off = '^$'; clipboard = '^(imm32.dll )?user32.dll$'; driven = '^(imm32.dll )?user32.dll$'; drives = '^(imm32.dll )?user32.dll$' }[$name]
        if (!$Window -and $expected -and $late -notmatch $expected) { throw "${name}: $names" }
        # The threads are not counted: Windows adds some of its own, and takes them away again.
        $rows += @(
            @("CPU time over 30 s, $when", ($process.TotalProcessorTime.TotalMilliseconds - $before[$name]), $cpu, 'ms'),
            @("Total memory (working set), $when", ($process.WorkingSet64 / 1KB), $total, 'KiB'),
            @("Own memory (private), $when", ($process.PrivateMemorySize64 / 1KB), $own, 'KiB')
        )
        $process.Modules.FileName | Where-Object { $_ -like "*\dwb-$PID\*" -and $_ -notlike '*.exe' } | ForEach-Object { throw "loaded: $_" }
        if ($Window) {
            $null = $process.CloseMainWindow()
            if (!$process.WaitForExit(5000)) { throw 'the window does not close' }
        }
        Use-Daemon $name
        & $command stop
        if (!$process.WaitForExit(5000) -or $process.ExitCode) { throw 'it does not end as it should' }
        $end = [Diagnostics.Stopwatch]::StartNew()
        while ($Window -and (Get-Process deskweaved -ErrorAction Ignore)) {
            if ($end.Elapsed.TotalSeconds -gt 5) { throw 'the daemon stays' }
            Start-Sleep -Milliseconds 50
        }
        $log = Get-Content -Raw "$folder\$name\DATA\deskweaved.log"
        if ($log -notmatch 'ready socket=' -or $log -notmatch 'stopped') { throw 'the daemon wrote no log' }
    }
} catch {
    Get-Content "$folder\*\DATA\deskweaved.log" -ErrorAction Ignore
    throw
} finally {
    $processes.Values | Where-Object { !$_.HasExited } | ForEach-Object { $_.Kill() }
}
Remove-Item -Recurse -Force $folder

$over = $false
$table = '| Check | Measured | Budget | Status |', '|---|---|---|---|'
foreach ($row in $rows) {
    $what, $measured, $limit, $unit = $row
    $measured = [Math]::Ceiling($measured)
    $status = 'ok'
    if ($measured -gt $limit) { $status = 'OVER'; $over = $true }
    $table += "| $what | $measured $unit | <= $limit $unit | $status |"
}
$table
if ($env:GITHUB_STEP_SUMMARY) { @('## Budget: Windows', '') + $table + '' | Add-Content $env:GITHUB_STEP_SUMMARY }
if ($over) { exit 1 }
