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
$wrong = @('vcruntime140.dll', 'iphlpapi.dll')
foreach ($file in $programs + $command) {
    $needs = [regex]::Matches([Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file)), '(?i)[\w-]+\.dll').Value | Sort-Object -Unique
    "$(Split-Path -Leaf $file) names: $needs"
    if ($missing = $needs -match 'vcruntime|msvcp') { throw "$file needs $missing, which Windows does not have" }
    $wrong += $needs
}

$folder = Join-Path ([IO.Path]::GetTempPath()) "dwb-$PID"
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder } # of a run that failed
$folder = (New-Item -ItemType Directory $folder).FullName
foreach ($name in 'RUNTIME', 'CONFIG', 'DATA') { Set-Item "env:DESKWEAVE_${name}_DIR" "$folder\$name" }
$env:DESKWEAVE_DISCOVERY_TARGETS = ''

# In a folder where somebody has put wrong libraries: bound to one of them it does not start.
Copy-Item ($programs + $command) $folder
$wrong | ForEach-Object { Copy-Item "$env:SystemRoot\System32\version.dll" "$folder\$_" }
$program = "$folder\$(Split-Path -Leaf $programs[0])"
$command = "$folder\deskweave.exe"
# Windows' own libraries for the icon cost memory, but only with the icon on: that is the first run.
$rows = foreach ($icon in $Window ? @('on') : @('on', 'off')) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process $program -PassThru
    $null = $process.Handle # else Windows forgets the exit code
    try {
        while ($Window -and !$process.MainWindowHandle) {
            if ($clock.Elapsed.TotalSeconds -gt 20) { throw 'no window' }
            Start-Sleep -Milliseconds 10
            $process.Refresh()
        }
        $start = $clock.ElapsedMilliseconds
        foreach ($try in 1..100) {
            & $command status *> $null
            if (!$LASTEXITCODE) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($LASTEXITCODE) { throw 'the daemon does not answer' }
        Start-Sleep 10
        # Windows counts this time in ticks of 16 ms: wake-ups shorter than that can be missed.
        $process.Refresh()
        $before = $process.TotalProcessorTime.TotalMilliseconds
        if ($icon -eq 'on') { Start-Sleep 30 }
        $process.Refresh()
        $names = $process.Modules.ModuleName
        $late = @($names -match '^(user32|shell32|imm32)\.dll$').Count
        if (!$Window -and $late -ne @{ on = 3; off = 0 }[$icon]) { throw "with the icon ${icon}: $names" }
        $process.Modules.FileName | Where-Object { $_ -like "*\dwb-$PID\*.dll" } | ForEach-Object { throw "loaded: $_" }
        # The threads are not counted: Windows adds some of its own, and takes them away again.
        if ($Window) {
            , @('`deskweave-ui` file size', (Get-Item $program).Length, 6291456, 'bytes')
            , @('Window: time to start, with the daemon', $start, 250, 'ms')
            , @('Window: CPU time over 30 s, at rest', ($process.TotalProcessorTime.TotalMilliseconds - $before), 35, 'ms')
            , @('Window: total memory (working set)', ($process.WorkingSet64 / 1KB), 27648, 'KiB')
            , @('Window: own memory (private)', ($process.PrivateMemorySize64 / 1KB), 7680, 'KiB')
            $null = $process.CloseMainWindow()
            if (!$process.WaitForExit(5000)) { throw 'the window does not close' }
        } elseif ($icon -eq 'on') {
            , @('`deskweaved` file size', (Get-Item $daemon).Length, 2162688, 'bytes')
            , @('`deskweave` file size', (Get-Item $command).Length, 327680, 'bytes')
            , @('CPU time over 30 s, idle', ($process.TotalProcessorTime.TotalMilliseconds - $before), 20, 'ms')
            , @('Total memory (working set), idle', ($process.WorkingSet64 / 1KB), 13312, 'KiB')
            , @('Own memory (private), idle', ($process.PrivateMemorySize64 / 1KB), 2432, 'KiB')
            & $command feature off icon | Out-Null
        } else {
            , @('Total memory, icon off', ($process.WorkingSet64 / 1KB), 10240, 'KiB')
            , @('Own memory, icon off', ($process.PrivateMemorySize64 / 1KB), 2048, 'KiB')
        }
        & $command stop | Out-Null
        if (!$process.WaitForExit(5000) -or $process.ExitCode) { throw 'it does not end as it should' }
        $end = [Diagnostics.Stopwatch]::StartNew()
        while (Get-Process deskweaved -ErrorAction Ignore) {
            if ($end.Elapsed.TotalSeconds -gt 5) { throw 'the daemon stays' }
            Start-Sleep -Milliseconds 50
        }
        $log = Get-Content -Raw "$folder\DATA\deskweaved.log"
        if ($log -notmatch 'ready socket=' -or $log -notmatch 'stopped') { throw 'the daemon wrote no log' }
    } catch {
        Get-Content "$folder\DATA\deskweaved.log" -ErrorAction Ignore | Out-Host
        throw
    } finally {
        if (!$process.HasExited) { $process.Kill() }
    }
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
if ($env:GITHUB_STEP_SUMMARY) { @("## Budget: Windows$($Window ? ', window' : '')", '') + $table + '' | Add-Content $env:GITHUB_STEP_SUMMARY }
if ($over) { exit 1 }
