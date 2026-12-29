# Runs the tests of the core on Windows: windows-tests.ps1 <features>
# Only for a machine of CI: it makes a second user, and one test changes the network.
param([Parameter(Mandatory)][string] $Features)
$ErrorActionPreference = 'Stop'
if (!$env:CI -or !$env:GITHUB_ACTIONS) { throw 'this changes the computer: only for a machine of CI' }

# Nobody prints it, and GitHub hides it if somebody does. It has what Windows asks for, in 14 characters:
# with more, `net user` stops and asks.
$password = 'aA1!' + [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(5))
Write-Output "::add-mask::$password"
net user other $password /add
if ($LASTEXITCODE) { throw 'no second user' }
$env:DESKWEAVE_TEST_USER = "other:$password"
$env:DESKWEAVE_TEST_ADMIN = '1'
$env:DESKWEAVE_TEST_MULTICAST = '1'
$env:DESKWEAVE_TEST_NETCHANGE = '1'
# The random walks of setup.rs take the same steps on each system, and Linux takes all of them. Here they need minutes.
$env:DESKWEAVE_TEST_WALKS = '20'

# Windows 11 asks about each program that listens, in front of the windows of the tests.
Set-NetFirewallProfile -All -NotifyOnListen False

# A new user of Windows 11 is asked about privacy first, and has no icons beside the clock until then.
if (Get-Process UserOOBEBroker, WWAHost, CloudExperienceHost* -ErrorAction SilentlyContinue) {
    $null = New-Item -Force HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE
    Set-ItemProperty HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE DisablePrivacyExperience 1 -Type DWord
    Stop-Process -Force -Name UserOOBEBroker, WWAHost, CloudExperienceHost*, explorer -ErrorAction SilentlyContinue
}

# On ARM something asks each 90 s to update WSL, in a console in front of the tests. This starts a program that only ends.
$wsl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\wsl.exe'
$null = New-Item -Force $wsl
Set-ItemProperty $wsl Debugger "$env:windir\System32\systray.exe"

cargo test -p deskweave -p deskweave-core --locked --no-default-features --features $Features --no-fail-fast -- --show-output |
    Tee-Object -Variable said
if ($LASTEXITCODE) { exit 1 }

# Without the second user or the rights some tests pass, too, but say so.
$untested = $said -match 'nothing tested|^skipped: '
$missing = 'another_user_is_refused', 'a_change_of_the_network_is_noticed' |
    Where-Object { !($said -match "^test $_ \.\.\. ok$") }
if ($missing -or $untested) { throw "not everything was tested: $missing $untested" }

# These move the real pointer and type, so they run alone, one after the other.
$env:DESKWEAVE_TEST_KVM = 'windows'
cargo test -p deskweave --locked --no-default-features --features $Features --test kvm -- --show-output --test-threads=1 |
    Tee-Object -Variable driven
if ($LASTEXITCODE) { exit 1 }
# One needs the inside of the capture: only there a hook can get lost.
cargo test -p deskweave --locked --no-default-features --features $Features --lib kvm::windows_capture -- --show-output --test-threads=1 |
    Tee-Object -Variable lost
if ($LASTEXITCODE) { exit 1 }
if ($lost -match 'skipped \(' -or !($lost -match '^test \S+::a_hook_that_is_lost_comes_back \.\.\. ok$')) { throw 'no hook was lost' }
Remove-Item env:DESKWEAVE_TEST_KVM
$passed = @($driven -match '^test by_windows::\S+ \.\.\. ok$').Count
$there = @(Select-String '^#\[test\]' crates/deskweave/tests/kvm/windows*.rs).Count
if ($driven -match 'skipped \(' -or !$there -or $passed -ne $there) { throw "not everything was tested: $passed of $there" }

# All programs share one clipboard. So its tests run alone, one after the other.
$env:DESKWEAVE_TEST_CLIPBOARD = 'windows'
$said = foreach ($tests in @('--lib', 'clipboard::windows'), @('--test', 'clipboard')) {
    cargo test -p deskweave --locked --no-default-features --features $Features @tests -- --show-output --test-threads=1 |
        Tee-Object -Variable part | Out-Host
    if ($LASTEXITCODE) { exit 1 }
    $part
}
# Windows has two kinds of heap, and what one forgives ends the process in the other. Programs for ARM get the newer one,
# those for Intel the older one. So the test for wrong memory runs once more with the newer one. It says which one it had.
$options = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\deskweaved.exe'
try {
    $null = New-Item -Force $options
    Set-ItemProperty $options FrontEndHeapDebugOptions 8 -Type DWord
    cargo test -p deskweave --locked --no-default-features --features $Features --test clipboard -- --show-output what_other_programs_do |
        Tee-Object -Variable part
    if ($LASTEXITCODE) { throw 'not with the segment heap' }
    if (!($part -match '^heap of the daemon: segment$')) { throw 'the segment heap was not tried' }
} finally {
    # An error here must not hide the first one.
    Remove-Item $options -ErrorAction Continue
}
Remove-Item env:DESKWEAVE_TEST_CLIPBOARD
$untested = $said -match 'skipped \('
$missing = 'clipboard::windows::tests::what_is_old_or_too_late_goes_nowhere', 'by_windows::text_keeps_its_lines_and_all_letters' |
    Where-Object { !($said -match "^test $_ \.\.\. ok$") }
if ($missing -or $untested) { throw "not everything was tested: $missing $untested" }

# The tests run as an administrator. Most people are none: so once the whole way as the second user, first
# without a folder for keys and settings, then with it.
$ordinary = @'
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((whoami /groups) -match 'S-1-5-32-544') { throw 'this is an administrator' }
# The variables are still those of the first user.
$env:USERPROFILE = 'C:\Users\other'
$env:LOCALAPPDATA = "$env:USERPROFILE\AppData\Local"
$env:DESKWEAVE_TCP_PORT = $env:DESKWEAVE_UDP_PORT = '0'
if (Test-Path "$env:LOCALAPPDATA\deskweave") { throw 'the folder is there already' }
foreach ($mdns in 'on', 'off') {
    $daemon = Start-Process ./deskweaved.exe -PassThru -WindowStyle Hidden -RedirectStandardError "log-$mdns"
    $null = $daemon.Handle # else Windows forgets the exit code
    foreach ($try in 1..100) {
        try { $status = ./deskweave.exe status; break } catch { if ($daemon.HasExited -or $try -eq 100) { throw } }
        Start-Sleep -Milliseconds 100
    }
    $status
    if (!($status -match "mdns $mdns$")) { throw "mdns is not $mdns" }
    # Received files go to Downloads, also when the user has moved that.
    $downloads = "$env:USERPROFILE\Downloads"
    if ($mdns -eq 'off') {
        $downloads = 'C:\weave-test\moved'
        $known = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders'
        Set-ItemProperty $known '{374DE290-123F-4565-9164-39C4925E467B}' $downloads
    }
    $files = ./deskweave.exe files
    if ($files -notcontains "folder:  $downloads") { throw "not in ${downloads}: $files" }
    if ($mdns -eq 'on') { ./deskweave.exe feature off mdns }
    ./deskweave.exe stop
    if (!$daemon.WaitForExit(5000) -or $daemon.ExitCode) { throw 'it does not end as it should' }
}
icacls "$env:LOCALAPPDATA\deskweave"
'an ordinary user can do all this'
'@
$folder = (New-Item -ItemType Directory C:\weave-test).FullName
icacls $folder /grant 'other:(OI)(CI)F'
Copy-Item target/debug/deskweave.exe, target/debug/deskweaved.exe $folder
Set-Content "$folder\ordinary.ps1" $ordinary
$login = [pscredential]::new('other', (ConvertTo-SecureString $password -AsPlainText -Force))
$run = '-NoProfile', '-Command', "try { & $folder\ordinary.ps1 *> $folder\said } catch { `$_ >> $folder\said }"
$user = Start-Process pwsh $run -Credential $login -LoadUserProfile -WorkingDirectory $folder -PassThru -WindowStyle Hidden
$ended = $user.WaitForExit(120000)
$said = Get-Content "$folder\said"
$said
if (!$ended -or $said[-1] -ne 'an ordinary user can do all this') {
    Get-Content "$folder\log-*"
    throw 'an ordinary user cannot use it'
}
