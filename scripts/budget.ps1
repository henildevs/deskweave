# Measures the release programs on Windows against the budgets, like budget.sh: budget.ps1 <target-dir> [-Window]
# -Window: the window, with the daemon beside it that it starts.
# Each one runs as people have it, with the real ports. A user has one service, so all but one get a user of their own;
# with `-Only <name>` such a user measures its own. Without -Window only in CI, where the users stay behind.
param([Parameter(Mandatory)][string] $Target, [switch] $Window, [string] $Only)
$ErrorActionPreference = 'Stop'
$daemon, $command = 'deskweaved', 'deskweave' | ForEach-Object { (Resolve-Path "$Target/$_.exe").Path }

$programs = $Window ? @((Resolve-Path "$Target/deskweave-ui.exe").Path, $daemon) : @($daemon)
if (!$Only) {
    # For any other kind than 2, Windows opens a black console.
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

    $shipped = $programs + $command + ($Window ? @() : "$Target/deskweave-media.exe")
    python "$PSScriptRoot/shipped.py" @shipped
    if ($LASTEXITCODE) { throw 'a program has what no released one may have' }

    if (!$Window -and !$env:CI) { throw 'only in CI' }
    $folder = Join-Path ([IO.Path]::GetTempPath()) "dwb-$PID"
    if (Test-Path $folder) { Remove-Item -Recurse -Force $folder } # of a run that failed
    $folder = (New-Item -ItemType Directory $folder).FullName

    # In a folder with a wrong library for each one that Windows has: bound to one of them it does not start.
    Copy-Item ($programs + $command) $folder
    $names = (Get-ChildItem "$env:SystemRoot\System32\*" -Include *.dll, *.drv).Name
    @('vcruntime140.dll') + $names | ForEach-Object { Copy-Item "$env:SystemRoot\System32\version.dll" "$folder\$_" }
}
if ($Only) { $folder = $Target }
$program = "$folder\$(Split-Path -Leaf $programs[0])"
$command = "$folder\deskweave.exe"

# Each daemon has its own folders. The one that is used also gets the commands.
function Use-Daemon($name) {
    if ($Only) {
        $env:USERPROFILE = "$folder\$name"
        $null = New-Item -ItemType Directory -Force "$folder\$name\Downloads"
    }
    $env:LOCALAPPDATA = (New-Item -ItemType Directory -Force "$folder\$name").FullName
    (New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\deskweave").FullName
}
function Wait-Answer($text, $question) {
    foreach ($try in 1..100) {
        $answer = & $command $question 2>&1 | Out-String
        if (!$LASTEXITCODE -and $answer -match $text) { return }
        Start-Sleep -Milliseconds 100
    }
    throw "'$question' does not say '$text': $answer"
}
$process = $null
function Start-Program($name) {
    $null = Use-Daemon $name
    # How long Windows itself takes to launch a new file (0.2 to 1 s at times) is not ours to limit.
    $script:process = Start-Process $program -PassThru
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
$usual = $env:LOCALAPPDATA
# While we have the port on which computers find each other, a service that starts hears no other one. It cannot be had
# if a Weave runs here already.
$held = [Net.Sockets.Socket]::new('InterNetwork', 'Dgram', 'Udp')
$held.ExclusiveAddressUse = $true
if (!$Only) { $held.Bind([Net.IPEndPoint]::new([Net.IPAddress]::Any, 1716)) }
if ($Window) { $held.Close() }
$others = [ordered]@{}
function Start-Others($names) {
    icacls $folder /grant '*S-1-5-32-545:(OI)(CI)F' | Out-Null # all users
    Copy-Item "$folder\nobody\deskweave\identity\cert.pem" $folder
    Copy-Item $PSCommandPath $folder
    Set-Content "$folder\id" $id
    foreach ($name in $names) {
        $password = 'aA1!' + [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(5))
        $password = ConvertTo-SecureString $password -AsPlainText -Force
        $null = New-LocalUser "weave-$name" -Password $password
        $login = [pscredential]::new("weave-$name", $password)
        $do = '-NoProfile', '-Command', "try { & '$folder\budget.ps1' '$folder' -Only $name *> '$folder\$name.said' } catch { `$_ >> '$folder\$name.said'; exit 1 }"
        # Without a profile, which PowerShell wants by itself and Windows makes in 14 s: Use-Daemon gives what a service needs of it.
        $others[$name] = Start-Process pwsh $do -Credential $login -LoadUserProfile:$false -WorkingDirectory $folder -PassThru -WindowStyle Hidden
        $null = $others[$name].Handle # else Windows forgets the exit code
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    foreach ($name in $names) {
        while (!(Test-Path "$folder\$name.runs")) {
            if ($others[$name].HasExited -or $clock.Elapsed.TotalSeconds -gt 60) { throw "$name does not start" }
            Start-Sleep -Milliseconds 100
        }
    }
}
try {
    # `may`: what a device may do that does not run any more. Without such a device a feature would be as light as the
    # one with the icon off. `late`: libraries of Windows that come only when they are needed. Downloads is known to
    # one of them (shell32) that takes memory of its own.
    $runs = $Window ? @(@{ name = 'idle'; when = 'window'; limits = 35, 26624, 7424 }) : @(
        # Windows' own libraries for the icon cost memory, but only with the icon on: that is this one.
        @{ name = 'idle'; when = 'idle'; limits = 20, 13312, 2432; late = '^imm32.dll shell32.dll user32.dll$' }
        @{ name = 'off'; when = 'icon off'; limits = 20, 10240, 2048; late = '^$' }
        @{ name = 'files'; when = 'files for a device that is away'; limits = 20, 12928, 2304
            may = 'files-receive', 'files-send'; says = 'receive: on' }
        @{ name = 'clipboard'; when = 'clipboard for a device that is away'; limits = 20, 11392, 2176
            may = 'clipboard', 'clipboard-images'; says = 'sync on, .* backend windows'; late = '^(imm32.dll )?user32.dll$' }
        @{ name = 'driven'; when = 'be controlled by a device that is away'; limits = 20, 10624, 2048
            may = @('kvm-receive'); says = 'receive on, backend windows'; late = '^(imm32.dll )?user32.dll$' }
        @{ name = 'drives'; when = 'control a device that is away'; limits = 20, 10624, 2048
            may = @('kvm-send'); says = 'send on, capture windows'; late = '^(imm32.dll )?user32.dll$' }
    )
    $rows = $Only ? @() : $Window ? @(
        # 5437440 until the app had its own buttons to minimize and to maximize, which made it 19 KB larger.
        , @('`deskweave-ui` file size', (Get-Item $program).Length, 5455872, 'bytes')
    ) : @(
        # 2650112 until plan 23a: the number is checked with a PAKE, which needs the arithmetic of a curve. 2662400 until plan
        # 23b: one computer chooses for both. With room for 23e.
        @('`deskweaved` file size', (Get-Item $daemon).Length, 2686976, 'bytes'),
        @('`deskweave` file size', (Get-Item $command).Length, 327680, 'bytes'),
        @('`deskweave-media` file size', (Get-Item "$Target/deskweave-media.exe").Length, 3500000, 'bytes')
    )
    if ($Only) { $runs = @($runs | Where-Object name -eq $Only); $id = Get-Content "$folder\id" }
    elseif (!$Window) { $runs = @(@{ name = 'nobody' }) + $runs[0] }
    foreach ($run in $runs) {
        $name = $run.name
        $own = Use-Daemon $name
        # The window: not its very first start, then it waits for "Go on" before the service comes (try-windows.ps1
        # looks at that).
        if ($Window) { '{}' | Set-Content "$own\config.json" }
        elseif ($name -ne 'idle') { '{ "icon": false, "mdns": false }' | Set-Content "$own\config.json" }
        if ($run.may) {
            $null = New-Item -ItemType Directory "$own\trusted"
            @{
                deviceId = $id; deviceName = 'Away'; deviceType = 'laptop'; protocolVersion = 8; pairedAt = 1
                certificate = [IO.File]::ReadAllText("$folder\cert.pem"); allow = $run.may
            } | ConvertTo-Json | Set-Content "$own\trusted\$id.json"
        }
        $start = Start-Program $name
        if ($name -eq 'nobody') {
            & $command stop
            if (!$process.WaitForExit(5000)) { throw 'it does not end' }
            $id = [regex]::Match((Get-Content -Raw "$own\deskweaved.log"), 'ready .* device=(\S+)').Groups[1].Value
            Start-Others 'off', 'files', 'clipboard', 'driven', 'drives'
            $held.Close()
            continue
        }
        if ($Window) { $rows += , @('Window: time until it shows', $start, 250, 'ms') }
        if ($name -eq 'drives') { $null = & $command kvm place $id right }
        if ($run.says) { Wait-Answer $run.says ($name -in 'driven', 'drives' ? 'kvm' : $name) }
        if ($Only) { $null = New-Item "$folder\$name.runs" }
        Start-Sleep 10
        # Windows counts this time in ticks of 16 ms: wake-ups shorter than that can be missed.
        $process.Refresh()
        $before = $process.TotalProcessorTime.TotalMilliseconds
        Start-Sleep 30
        $process.Refresh()
        $names = $process.Modules.ModuleName
        $late = ($names -match '^(user32|shell32|imm32)\.dll$' | Sort-Object) -join ' '
        if ($run.late -and $late -notmatch $run.late) { throw "${name}: $names" }
        $when = $run.when
        $cpu, $total, $private = $run.limits
        # The threads are not counted: Windows adds some of its own, and takes them away again.
        $rows += @(
            @("CPU time over 30 s, $when", ($process.TotalProcessorTime.TotalMilliseconds - $before), $cpu, 'ms'),
            @("Total memory (working set), $when", ($process.WorkingSet64 / 1KB), $total, 'KiB'),
            @("Own memory (private), $when", ($process.PrivateMemorySize64 / 1KB), $private, 'KiB')
        )
        $process.Modules.FileName | Where-Object { $_ -like "*\dwb-$PID\*" -and $_ -notlike '*.exe' } | ForEach-Object { throw "loaded: $_" }
        if ($Window) {
            $null = $process.CloseMainWindow()
            if (!$process.WaitForExit(5000)) { throw 'the window does not close' }
        }
        # At rest means alone: nobody has found anybody else.
        $found = @(& $command devices --json | ConvertFrom-Json)
        $known = [int]($name -notin 'idle', 'off')
        if ($found.Count -ne $known -or $found.connected -contains $true) { throw "$name was not alone: $($found | ConvertTo-Json)" }
        & $command stop
        if (!$process.WaitForExit(5000) -or $process.ExitCode) { throw 'it does not end as it should' }
        $end = [Diagnostics.Stopwatch]::StartNew()
        while ($Window -and (Get-Process deskweaved -ErrorAction Ignore)) {
            if ($end.Elapsed.TotalSeconds -gt 5) { throw 'the daemon stays' }
            Start-Sleep -Milliseconds 50
        }
        $log = Get-Content -Raw "$own\deskweaved.log"
        if ($log -notmatch 'ready socket=' -or $log -notmatch 'stopped') { throw 'the daemon wrote no log' }
    }
    foreach ($name in $others.Keys) {
        if (!$others[$name].WaitForExit(60000) -or $others[$name].ExitCode) { throw "${name}: see above" }
        $rows += Get-Content -Raw "$folder\$name.json" | ConvertFrom-Json -NoEnumerate
    }
} catch {
    if ($Only) { throw } # all that it says is in one of these files already
    Get-Content "$folder\*.said", "$folder\*\deskweave\deskweaved.log" -ErrorAction Ignore
    throw
} finally {
    if ($process -and !$process.HasExited) { $process.Kill() }
    $env:LOCALAPPDATA = $usual
    $held.Close()
    $others.Values | Where-Object { !$_.HasExited } | ForEach-Object { $_.Kill($true) }
}
if ($Only) {
    ConvertTo-Json $rows | Set-Content "$folder\$Only.json"
    [IO.Directory]::Delete("$folder\$Only", $true) # nobody else may, and Remove-Item wants to look at the folders above
    return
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
