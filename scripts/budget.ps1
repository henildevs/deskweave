# Measures the release programs on Windows against the budgets, like budget.sh: budget.ps1 <target-dir>
param([Parameter(Mandatory)][string] $Target)
$ErrorActionPreference = 'Stop'
$daemon, $command = 'deskweaved', 'deskweave' | ForEach-Object { (Resolve-Path "$Target/$_.exe").Path }

# For any other kind than 2, Windows opens a black console.
foreach ($file in @($daemon)) {
    $bytes = [IO.File]::ReadAllBytes($file)
    $kind = [BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 0x3c) + 0x5c)
    if ($kind -ne 2) { throw "$file opens a console" }
}

# They have to start on a computer without the part of the C runtime that Windows does not have.
$wrong = @('vcruntime140.dll', 'iphlpapi.dll')
foreach ($file in $daemon, $command) {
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
Copy-Item $daemon, $command $folder
$wrong | ForEach-Object { Copy-Item "$env:SystemRoot\System32\version.dll" "$folder\$_" }
$program = "$folder\deskweaved.exe"
$command = "$folder\deskweave.exe"
$process = Start-Process $program -PassThru
$null = $process.Handle # else Windows forgets the exit code
try {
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
    Start-Sleep 30
    $process.Refresh()
    # The threads are not counted: Windows adds some of its own, and takes them away again.
    $rows = @(
        @('`deskweaved` file size', (Get-Item $daemon).Length, 2162688, 'bytes'),
        @('`deskweave` file size', (Get-Item $command).Length, 327680, 'bytes'),
        @('CPU time over 30 s, idle', ($process.TotalProcessorTime.TotalMilliseconds - $before), 20, 'ms'),
        @('Total memory (working set), idle', ($process.WorkingSet64 / 1KB), 10240, 'KiB'),
        @('Own memory (private), idle', ($process.PrivateMemorySize64 / 1KB), 2048, 'KiB')
    )
    $process.Modules.FileName | Where-Object { $_ -like "*\dwb-$PID\*.dll" } | ForEach-Object { throw "loaded: $_" }
    & $command stop
    if (!$process.WaitForExit(5000) -or $process.ExitCode) { throw 'the daemon does not end as it should' }
    $log = Get-Content -Raw "$folder\DATA\deskweaved.log"
    if ($log -notmatch 'ready socket=' -or $log -notmatch 'stopped') { throw 'the daemon wrote no log' }
} catch {
    Get-Content "$folder\DATA\deskweaved.log" -ErrorAction Ignore
    throw
} finally {
    if (!$process.HasExited) { $process.Kill() }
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
