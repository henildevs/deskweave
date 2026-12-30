# Installs Weave on this Windows computer, updates it while it runs, tries what can go wrong, and removes it:
# try-windows.ps1 <installer> <installer of a higher version> <folder for pictures of the pages>
# Only for a computer that is thrown away afterwards: it changes the colours of Windows and makes a small disk.
param([Parameter(Mandatory)][string] $Old, [Parameter(Mandatory)][string] $New, [Parameter(Mandatory)][string] $Pictures)
$ErrorActionPreference = 'Stop'
if (!$env:CI) { throw 'only in CI' }
$Old, $New = $Old, $New | ForEach-Object { (Resolve-Path $_).Path }
$Pictures = (New-Item -ItemType Directory -Force $Pictures).FullName
$name = [regex]::Match((Get-Content -Raw "$PSScriptRoot/../crates/deskweave-core/src/name.rs"), '(?m)^ *"(.*)"\r?$').Groups[1].Value
$oldVersion, $newVersion = $Old, $New | ForEach-Object { (Get-Item $_).VersionInfo.ProductVersion }
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Win {
    [DllImport("ntdll")] public static extern int NtSuspendProcess(IntPtr process);
    [DllImport("ntdll")] public static extern int NtResumeProcess(IntPtr process);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string kind, string title);
    [DllImport("user32")] public static extern IntPtr GetDesktopWindow();
    [DllImport("user32")] public static extern IntPtr GetDlgItem(IntPtr window, int id);
    [DllImport("user32")] public static extern bool PostMessage(IntPtr window, uint message, IntPtr a, IntPtr b);
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int w, int h, uint how);
    [DllImport("user32")] static extern bool SetProcessDpiAwarenessContext(IntPtr how);
    [DllImport("user32")] static extern bool EnumChildWindows(IntPtr window, Each each, IntPtr a);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int length);
    [DllImport("userenv", CharSet = CharSet.Unicode)] public static extern int CreateAppContainerProfile(string name, string shown, string text, IntPtr rights, int count, out IntPtr sid);
    [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr window, int what, out Rect rect, int size);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern bool SystemParametersInfo(uint what, int size, ref Contrast how, uint tell);
    delegate bool Each(IntPtr window, IntPtr a);
    struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Contrast { public int Size, Flags; public string Scheme; }
    static Win() { SetProcessDpiAwarenessContext((IntPtr)(-4)); } // else a picture of a large page is cut off

    // What stands in all visible parts, one line for each.
    public static string Text(IntPtr window) {
        var all = new StringBuilder();
        EnumChildWindows(window, (child, _) => {
            var text = new StringBuilder(1000);
            if (IsWindowVisible(child) && GetWindowText(child, text, 1000) > 0) all.AppendLine(text.ToString());
            return true;
        }, IntPtr.Zero);
        return all.ToString();
    }
    public static IntPtr Child(IntPtr window, string start) {
        var found = IntPtr.Zero;
        EnumChildWindows(window, (child, _) => {
            var text = new StringBuilder(1000);
            GetWindowText(child, text, 1000);
            if (IsWindowVisible(child) && text.ToString().StartsWith(start)) found = child;
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static int[] Place(IntPtr window) {
        Rect r;
        if (DwmGetWindowAttribute(window, 9, out r, 16) != 0) GetWindowRect(window, out r); // 9: without the shadow
        return new[] { r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top };
    }
    public static void HighContrast(bool on) {
        var how = new Contrast { Size = Marshal.SizeOf<Contrast>(), Flags = on ? 1 : 0, Scheme = "High Contrast Black" };
        SystemParametersInfo(0x43, how.Size, ref how, 3);
    }
}
'@

$now = 'getting ready'
$clock = [Diagnostics.Stopwatch]::StartNew()
function Step($text) { $script:now = $text; '{0,5:n1} s  {1}' -f $clock.Elapsed.TotalSeconds, $text | Out-Host }
function Wait-Until($what, $question, $seconds = 20) {
    $end = [Diagnostics.Stopwatch]::StartNew()
    while (!($answer = & $question)) {
        if ($end.Elapsed.TotalSeconds -gt $seconds) { throw "${what}: not after $seconds s" }
        Start-Sleep -Milliseconds 50
    }
    $answer
}
# Start-Process -Wait would also wait for the app that the installer opens.
function Invoke-Program($file, $options, $seconds = 60) {
    $process = Start-Process $file $options -PassThru
    $null = $process.Handle # else Windows forgets the exit code
    if (!$process.WaitForExit($seconds * 1000)) { $process.Kill(); throw "$file $options does not end" }
    $process.ExitCode
}
function Get-Ours { Get-Process deskweaved, deskweave-ui, deskweave, deskweave-media -ErrorAction Ignore | Where-Object Path -like "$place\*" }
# A program of a build for trying, which the installers here do not have. This one only shows a window, and lives two
# seconds longer than that: so the installer has to wait for its end.
function Start-Media {
    $source = "$folder\media.cs"
    'class Media { static void Main() { System.Windows.Forms.Application.Run(new System.Windows.Forms.Form()); System.Threading.Thread.Sleep(2000); } }' | Set-Content $source
    & "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe "/out:$place\deskweave-media.exe" $source | Out-Host
    $null = Start-Process "$place\deskweave-media.exe"
    $null = Wait-Until 'the program for trying' { [long](Get-Ours | Where-Object Name -eq deskweave-media).MainWindowHandle }
}
# The content of all files, and what Windows knows.
function Get-State($folder) {
    (Get-ChildItem -Recurse -File $folder -ErrorAction Ignore | Get-FileHash | ForEach-Object { "$($_.Path) $($_.Hash)" }) -join "`n"
}
# Settings, keys and devices, but not when a device was last there: the end of the service writes that.
function Get-Settings {
    Get-State "$settings\identity"
    Get-FileHash "$settings\config.json" | ForEach-Object Hash
    Get-ChildItem "$settings\trusted" | ForEach-Object { Get-Content -Raw $_ | ConvertFrom-Json | Select-Object * -ExcludeProperty lastSeen | ConvertTo-Json }
}
function Assert-Installed($version) {
    $files = (Get-ChildItem $place).Name -join ' '
    if ($files -ne 'deskweave-ui.exe deskweave.exe deskweaved.exe font-license.txt licence.txt licences.txt uninstall.exe') { throw "in the folder: $files" }
    python "$PSScriptRoot/shipped.py" (Get-ChildItem "$place\*.exe").FullName
    if ($LASTEXITCODE) { throw 'an installed program has what no released one may have' }
    Assert-Listed $version
}
function Assert-Listed($version) {
    $entry = Get-ItemProperty $key
    $expected = [ordered]@{
        DisplayName = $name; DisplayVersion = $version; InstallLocation = $place; DisplayIcon = "$place\deskweave-ui.exe"
        UninstallString = "`"$place\uninstall.exe`""; QuietUninstallString = "`"$place\uninstall.exe`" /S"
    }
    foreach ($field in $expected.Keys) { if ($entry.$field -ne $expected[$field]) { throw "${field}: $($entry.$field)" } }
    $size = (Get-ChildItem $place | Measure-Object Length -Sum).Sum / 1KB
    if ([Math]::Abs($entry.EstimatedSize - $size) -gt 400) { throw "it says $($entry.EstimatedSize) KB, and has $size" }
    if (!(Test-Path $link)) { throw 'it is not in the start menu' }
    # `WScript.Shell` does not know the letters of the name.
    $to = (New-Object -ComObject Shell.Application).NameSpace((Split-Path $link)).ParseName("$name.lnk").GetLink.Path
    if ($to -ne "$place\deskweave-ui.exe") { throw "the start menu opens $to" }
}
function Install($file, $expected = 0) {
    $code = Invoke-Program $file '/S'
    if ($code -ne $expected) { throw "$file ends with $code, not with $expected" }
}
# The same, while another program (a virus scanner, say) holds a new file: until the files have changed places for a second, or to the end.
function Install-Held($file, $expected, [switch] $ToTheEnd) {
    $process = Start-Process $file '/S' -PassThru
    $null = $process.Handle
    $held = Wait-Until 'its new file' { try { [IO.File]::Open("$place\deskweave-new\licences.txt", 'Open', 'Read', 'None') } catch {} }
    if (!$ToTheEnd) {
        $null = Wait-Until 'the old files go' { Test-Path "$place\deskweave-old" }
        Start-Sleep 1
        $held.Close()
    }
    if (!$process.WaitForExit(60000)) { $process.Kill(); throw "$file does not end" }
    $held.Close()
    if ($process.ExitCode -ne $expected) { throw "$file ends with $($process.ExitCode), not with $expected" }
}
# It copies itself into the temporary folder, and the copy goes on alone.
function Get-Uninstaller { Get-Process | Where-Object Path -like '*\~nsu*' }
function Remove-Weave {
    $null = Invoke-Program "$place\uninstall.exe" '/S'
    $null = Wait-Until 'the uninstaller ends' { !(Get-Uninstaller) } 60
}
# With its button: while NSIS unpacks, it can show a small one without.
function Get-Page { Wait-Until 'the page' { $page = [Win]::FindWindow('#32770', $name); if ([Win]::Text($page) -match 'Cancel') { $page } } }
# It also answers whether the page is light, by a point at its left edge.
function Save-Picture($page, $file) {
    $x, $y, $width, $height = [Win]::Place($page)
    $picture = [Drawing.Bitmap]::new($width, $height)
    $draw = [Drawing.Graphics]::FromImage($picture)
    $draw.CopyFromScreen($x, $y, 0, 0, $picture.Size)
    $picture.Save("$Pictures\$file.png")
    $picture.GetPixel(14, [int]($height * 0.72)).GetBrightness() -gt 0.5
    $draw.Dispose(); $picture.Dispose()
}
function Press($page, $button) { $null = [Win]::PostMessage($button, 0xF5, 0, 0) } # BM_CLICK

# Our own computer has the places of a person whose name is not easy. Windows itself follows these variables.
# They lie on a small disk of their own, which can be filled. Not below the temporary folder: from there it does not start at login.
$folder = "$env:SystemDrive\tw-$PID"
$null = New-Item -ItemType Directory "$folder\disk"
"create vdisk file=`"$folder\disk.vhdx`" maximum=200 type=expandable`nattach vdisk`ncreate partition primary`nformat fs=ntfs quick`nassign mount=`"$folder\disk`"" |
    Set-Content -Encoding ascii "$folder\disk.txt"
$said = diskpart /s "$folder\disk.txt" | Out-String
if ($LASTEXITCODE) { throw $said }
$at = "$folder\disk\Zo$([char]0xeb) $([char]0x4e2d)$([char]0x6587) with a long name"
$null = New-Item -ItemType Directory $at

$env:USERPROFILE = $at
$env:LOCALAPPDATA, $env:APPDATA = "$at\AppData\Local", "$at\AppData\Roaming"
$null = New-Item -ItemType Directory $env:LOCALAPPDATA, "$env:APPDATA\Microsoft\Windows\Start Menu\Programs"
$place = "$env:LOCALAPPDATA\Programs\$name"
$settings = "$env:LOCALAPPDATA\deskweave"
$link = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\$name.lnk"
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\deskweave'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$themes = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
# Both use the ports that people have, so no other one may run here.
if (Get-NetUDPEndpoint -LocalPort 1716 -ErrorAction Ignore) { throw 'a Weave runs here already' }

function Invoke-Here { & "$place\deskweave.exe" @args 2>&1 | Out-String }
# The other computer: always the older programs, for another user of this one, as each user has one service.
$other = "$folder\other"
$password = 'aA1!' + [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(5))
$password = ConvertTo-SecureString $password -AsPlainText -Force
$null = New-LocalUser other -Password $password
$login = [pscredential]::new('other', $password)
function Invoke-There($program, $arguments) {
    $ours, $env:LOCALAPPDATA = $env:LOCALAPPDATA, "$other\local"
    try {
        $how = @{ Credential = $login; LoadUserProfile = $false; WorkingDirectory = $other; PassThru = $true }
        if ($program -eq 'deskweaved') { return Start-Process "$other\deskweaved.exe" @how }
        # It shows the number while it runs, and ends by itself when it was typed.
        $says = $arguments -contains 'show' ? "$folder\number" : "$folder\said"
        $process = Start-Process "$other\deskweave.exe" $arguments @how -WindowStyle Hidden -RedirectStandardOutput $says
        if ($arguments -contains 'show') { return $process }
        $null = $process.Handle # else Windows forgets the exit code
        $process.WaitForExit()
        $global:LASTEXITCODE = $process.ExitCode
        Get-Content -Raw $says
    } finally {
        $env:LOCALAPPDATA = $ours
    }
}
function Start-Weave {
    Start-Process $link
    Wait-Until 'the app' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    Wait-Until 'its service' { $null = Invoke-Here status; !$LASTEXITCODE }
}
# Before the first press on "Go on" nothing starts: Windows would ask about the firewall.
function Start-First {
    Start-Process $link
    # The title first: the library of the app has an invisible window of its own, without one.
    $null = Wait-Until 'the app for the first time' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    Start-Sleep 5
    $window = (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowHandle
    if (Get-Ours | Where-Object Name -eq deskweaved) { throw 'its service runs before somebody wanted it' }
    if ((Test-Path "$settings\config.json") -or (Test-Path "$settings\identity")) { throw 'there are settings before somebody wanted any' }
    $null = [Win]::PostMessage($window, 0x100, 9, 0xF0001) # WM_KEYDOWN, Tab: to the only button of the page
    $null = Wait-Until 'its service after "Go on"' {
        $null = [Win]::PostMessage($window, 0x100, 13, 0x1C0001) # Return
        Start-Sleep 1
        $null = Invoke-Here status; !$LASTEXITCODE
    }
}
function Assert-Connected {
    $null = Invoke-There deskweave @('refresh')
    Wait-Until 'both computers are connected' { $null = Invoke-Here refresh; $said = Invoke-Here ping $theirs; !$LASTEXITCODE }
    $null = Wait-Until 'the other one reaches this one' { $null = Invoke-There deskweave @('ping', $ours); !$LASTEXITCODE }
}

try {
    Step 'the first time, and another program holds a new file'
    Install-Held $Old 2 -ToTheEnd
    # Only what was held can still be there.
    $left = (Get-ChildItem -Recurse -File $place -ErrorAction Ignore).FullName
    if ($left -and $left -ne "$place\deskweave-new\licences.txt") { throw "left: $left" }
    foreach ($gone in $key, $link) { if (Test-Path $gone) { throw "$gone is there" } }
    Remove-Item -Recurse $place -ErrorAction Ignore

    Step "installing $oldVersion without a word, and a new file is held for a second"
    Install-Held $Old 0
    Assert-Installed $oldVersion
    $says = (Get-Item "$place\deskweave.exe").VersionInfo.ProductVersion
    if ($says -ne $oldVersion) { throw "the installer says $oldVersion, and the program in it $says" }
    if (Get-Ours) { throw 'it runs, although nobody opened it' }
    if (Test-Path $settings) { throw 'it made settings, although nobody opened it' }
    if ((Get-Content -Raw "$place\licence.txt") -notmatch 'GNU GENERAL PUBLIC LICENSE') { throw 'the licence is missing' }

    Step 'the pages'
    $state = Get-State $place
    foreach ($look in 'light', 'dark', 'contrast') {
        if ($look -eq 'contrast') { [Win]::HighContrast($true); Start-Sleep 3 }
        Set-ItemProperty $themes AppsUseLightTheme ([int]($look -eq 'light')) -Type DWord
        $installer = Start-Process $New -PassThru
        $page = Get-Page
        $null = [Win]::SetWindowPos($page, -1, 0, 0, 0, 0, 3) # above everything, for the picture
        Start-Sleep -Milliseconds 700
        if ((Save-Picture $page "update-$look") -ne ($look -eq 'light')) { throw "the page has the wrong colours for $look" }
        if ([Win]::Text($page) -notmatch [regex]::Escape("$name $newVersion takes the place of $oldVersion.")) { throw [Win]::Text($page) }
        if ($look -eq 'light') {
            Install $Old 2 # started twice
            Assert-Installed $oldVersion
        }
        Press $page ([Win]::GetDlgItem($page, 2)) # Cancel
        # Ours is done when the page is empty. Then Windows itself moves the focus away, and starts its text input for that if nothing
        # has used it on this computer yet: on a fresh one this can take seconds. The next times it is there already.
        $null = Wait-Until 'its page goes' { [Win]::Text($page) -notmatch 'takes the place' } 5
        $null = Wait-Until 'it closes' { $installer.HasExited } $(if ($look -eq 'light') { 60 } else { 5 })

        $null = Start-Process "$place\uninstall.exe"
        $page = Get-Page
        $null = [Win]::SetWindowPos($page, -1, 0, 0, 0, 0, 3)
        Start-Sleep -Milliseconds 700
        if ((Save-Picture $page "remove-$look") -ne ($look -eq 'light')) { throw "the page has the wrong colours for $look" }
        Press $page ([Win]::GetDlgItem($page, 2))
        Wait-Until 'it closes' { !(Get-Uninstaller) } | Out-Null
    }
    [Win]::HighContrast($false)
    Set-ItemProperty $themes AppsUseLightTheme 1
    if ((Get-State $place) -ne $state) { throw 'something has changed' }

    Step 'starting it for the first time, and connecting it with another computer'
    Start-First
    $null = New-Item -ItemType Directory "$other\local"
    icacls $other /grant 'other:(OI)(CI)F'
    Copy-Item "$place\deskweave*.exe" $other
    $service = Invoke-There deskweaved
    $null = Wait-Until 'the other one' { $null = Invoke-There deskweave @('status'); !$LASTEXITCODE }
    $ours = (Invoke-Here status --json | ConvertFrom-Json).device_id
    $theirs = (Invoke-There deskweave @('status', '--json') | ConvertFrom-Json).device_id
    $null = Wait-Until 'they see each other' {
        $null = Invoke-There deskweave @('refresh')
        (Invoke-Here devices --json | ConvertFrom-Json | Where-Object id -eq $theirs).connected
    }
    $shows = Invoke-There deskweave @('number', 'show')
    $number = Wait-Until 'the number' { [regex]::Match("$(Get-Content -Raw "$folder\number")", '(?m)^number (\d{4})').Groups[1].Value }
    Invoke-Here number $theirs $number | Out-Host
    if (!$shows.WaitForExit(10000)) { throw 'it still shows the number' }
    Assert-Connected
    # A user has one service, however the folder of its settings is written.
    $usual, $env:LOCALAPPDATA = $env:LOCALAPPDATA, "$at\AppData\..\AppData\Local"
    $second = Start-Process "$place\deskweaved.exe" -PassThru
    $env:LOCALAPPDATA = $usual
    if (!$second.WaitForExit(10000)) { $second.Kill(); throw 'a second service runs' }
    Invoke-Here login on | Out-Host
    if ((Get-ItemProperty $run -ErrorAction Ignore).$name -ne "`"$place\deskweaved.exe`"") { throw 'the start at login is not there' }

    Step "updating to $newVersion while it is open"
    Invoke-Here files folder $at | Out-Host
    $before = (Get-Settings) -join "`n"
    if (($before -split "`n").Count -lt 4) { throw 'too few settings' }
    if ((Get-Ours).Count -ne 2) { throw "these run: $(Get-Ours)" }
    $was = (Get-FileHash "$place\*.exe").Hash
    Start-Media
    Install $New
    Assert-Installed $newVersion
    if ((Get-FileHash "$place\*.exe").Hash | Where-Object { $_ -in $was }) { throw 'an old program is still there' }
    if (Get-Ours) { throw 'the old programs still run' }
    if (((Get-Settings) -join "`n") -ne $before) { throw 'other settings, keys or devices' }
    $null = Start-Weave
    Assert-Connected
    if ((Invoke-Here login) -notmatch 'on') { throw 'the start at login is off' }

    Step 'an update while another program holds a file'
    $state = Get-State $place
    # And an earlier time was cut off while the files changed places.
    $null = New-Item -ItemType Directory "$place\deskweave-old"
    Move-Item "$place\deskweave-ui.exe" "$place\deskweave-old"
    $held = [IO.File]::Open("$place\licences.txt", 'Open', 'Read', 'None')
    $installer = Start-Process $Old -PassThru
    $null = $installer.Handle
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $box = Wait-Until 'it says so' { $box = [Win]::FindWindow('#32770', $name); if ([Win]::Text($box) -match 'Another program holds') { $box } } 40
    Press $box ([Win]::GetDlgItem($box, 2)) # Cancel
    if (!$installer.WaitForExit(10000) -or $installer.ExitCode -ne 2) { throw 'it does not end with 2' }
    $held.Close()
    $null = Wait-Until 'the old app is open again' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    if ((Get-State $place) -ne $state) { throw 'something has changed' }
    Assert-Installed $newVersion

    Step 'an update while its service hangs'
    $null = Start-Weave
    $hanging = Get-Ours | Where-Object Name -eq deskweaved
    $null = [Win]::NtSuspendProcess($hanging.Handle)
    $installer = Start-Process $Old -PassThru
    $null = $installer.Handle
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $box = Wait-Until 'it says so' { $box = [Win]::FindWindow('#32770', $name); if ([Win]::Text($box) -match 'still running') { $box } } 60
    Press $box ([Win]::GetDlgItem($box, 2)) # Cancel
    if (!$installer.WaitForExit(10000) -or $installer.ExitCode -ne 2) { throw 'it does not end with 2' }
    $null = [Win]::NtResumeProcess($hanging.Handle)
    $null = Wait-Until 'the old app is open again after a hang' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    if ((Get-State $place) -ne $state) { throw 'something has changed' }

    Step 'an update that is cut off'
    taskkill /im deskweave-ui.exe | Out-Null
    $null = Wait-Until 'the app closes' { !(Get-Ours | Where-Object Name -eq deskweave-ui) }
    $null = Invoke-Here stop # else Windows itself protects its file
    $null = Wait-Until 'it ends' { !(Get-Ours) }
    $cut = Start-Process $Old '/S' -PassThru
    Wait-Until 'its new files' { Test-Path "$place\deskweave-new\deskweave.exe" } | Out-Null
    $cut.Kill()
    $cut.WaitForExit()
    $there = (Get-State $place) -split "`n"
    if ($state -split "`n" | Where-Object { $_ -notin $there }) { throw 'something has changed' }
    Install $New
    if ((Get-State $place) -ne $state) { throw 'something is left' }

    Step 'an update that brings a file, and a new one is held for a second'
    Remove-Item "$place\licence.txt"
    Install-Held $New 0
    if ((Get-State $place) -ne $state) { throw 'something is missing' }

    Step 'an update while another program holds a new file, and Retry'
    $installer = Start-Process $Old -PassThru
    $null = $installer.Handle
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $held = Wait-Until 'its new file' { try { [IO.File]::Open("$place\deskweave-new\licences.txt", 'Open', 'Read', 'None') } catch {} }
    $box = Wait-Until 'it says so' { $box = [Win]::FindWindow('#32770', $name); if ([Win]::Text($box) -match 'Another program holds') { $box } } 40
    $there = Get-ChildItem -File $place | Get-FileHash | ForEach-Object { "$($_.Path) $($_.Hash)" } # without the new ones: one is held
    if ($state -split "`n" | Where-Object { $_ -notin $there }) { throw 'something has changed while it asks' }
    $held.Close()
    Press $box ([Win]::GetDlgItem($box, 4)) # Retry
    if (!$installer.WaitForExit(20000) -or $installer.ExitCode) { throw 'Retry does not work' }
    Assert-Installed $oldVersion
    $null = Wait-Until 'the app opens after Retry' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    Install $New
    if ((Get-State $place) -ne $state) { throw 'other files after Retry' }

    Step 'an update on a full disk, after one that was cut off while the files changed places'
    $null = New-Item -ItemType Directory "$place\deskweave-old"
    Move-Item "$place\deskweave-ui.exe" "$place\deskweave-old"
    $free = (Get-Volume -FilePath $at).SizeRemaining
    fsutil file createnew "$folder\disk\large" ($free - 8MB) | Out-Null
    Install $Old 2
    if ((Get-State $place) -ne $state) { throw 'something has changed' }
    Remove-Item "$folder\disk\large"

    Step 'removing it while it runs'
    $null = Start-Weave
    $kept = (Get-ChildItem -Recurse -File $settings | Where-Object Name -notlike '*.log*').FullName -join "`n"
    'mine' | Set-Content "$place\mine.txt"
    Set-ItemProperty $run another 'something'
    $state = Get-State $place
    $null = New-Item -ItemType Directory "$place\deskweave-new" # left by an update that was cut off
    Copy-Item "$place\deskweave-ui.exe" "$place\deskweave-new"
    $held = [IO.File]::Open("$place\licences.txt", 'Open', 'Read', 'None')
    Remove-Weave
    if (Get-Ours) { throw 'removing it without a word has opened it' }
    if (!(Test-Path "$place\uninstall.exe")) { throw 'it was removed although a file was held' }
    $null = Start-Process "$place\uninstall.exe"
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $box = Wait-Until 'it says so' { $box = [Win]::FindWindow('#32770', $name); if ([Win]::Text($box) -match 'Another program holds') { $box } } 40
    if (Get-Ours) { throw 'it still runs while it asks' }
    Press $box ([Win]::GetDlgItem($box, 2)) # Cancel
    $null = Wait-Until 'the uninstaller ends' { !(Get-Uninstaller) }
    $held.Close()
    $null = Wait-Until 'the app is open again after removing gave up' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle }
    if ((Get-State $place) -ne $state) { throw 'it was removed by half' }
    Assert-Listed $newVersion
    $null = Start-Weave
    Start-Media
    Remove-Weave
    if ((Get-ChildItem $place).Name -ne 'mine.txt') { throw "left: $((Get-ChildItem $place).Name)" }
    foreach ($gone in $key, $link) { if (Test-Path $gone) { throw "$gone is still there" } }
    if ((Get-ItemProperty $run -ErrorAction Ignore).$name) { throw 'the start at login is still there' }
    if ((Get-ItemProperty $run -ErrorAction Ignore).another -ne 'something') { throw 'the start of another program is gone' }
    if (Get-Ours) { throw 'it still runs' }
    if ($kept -ne ((Get-ChildItem -Recurse -File $settings | Where-Object Name -notlike '*.log*').FullName -join "`n")) { throw 'the settings have changed' }
    Remove-Item "$place\mine.txt"

    Step 'installing with a click, and it opens'
    $null = Start-Process $New
    $page = Get-Page
    $null = [Win]::SetWindowPos($page, -1, 0, 0, 0, 0, 3)
    Start-Sleep -Milliseconds 700
    $null = Save-Picture $page "install-light"
    Press $page ([Win]::GetDlgItem($page, 1))
    Wait-Until 'the app opens' { (Get-Ours | Where-Object Name -eq deskweave-ui).MainWindowTitle } | Out-Null
    Assert-Installed $newVersion
    Assert-Connected

    Step 'updating with a click while it is open, and it opens again'
    $before = (Get-Ours | Where-Object Name -eq deskweave-ui).Id
    $null = Start-Process $New
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $null = Wait-Until 'the new app opens' { (Get-Ours | Where-Object { $_.Name -eq 'deskweave-ui' -and $_.Id -ne $before }).MainWindowTitle }

    Step 'removing it with a click, and the settings stay'
    $before = (Get-Settings) -join "`n"
    $null = Start-Process "$place\uninstall.exe"
    $page = Get-Page
    Press $page ([Win]::GetDlgItem($page, 1))
    $null = Wait-Until 'the programs are gone' { !(Test-Path $place) -and !(Get-Uninstaller) }
    if (((Get-Settings) -join "`n") -ne $before) { throw 'other settings, keys or devices' }
    Install $New
    $null = Start-Weave

    Step 'removing it with a click, and the settings, too'
    Set-ItemProperty $run $name '"C:\elsewhere\deskweaved.exe"' # the start at login of another copy
    $null = New-Item -ItemType Directory "$folder\elsewhere"
    'mine' | Set-Content "$folder\elsewhere\mine.txt"
    $null = New-Item -ItemType Junction "$settings\elsewhere" -Target "$folder\elsewhere"
    $null = [Win]::CreateAppContainerProfile('deskweave.view', $name, $name, 0, 0, [ref][IntPtr]::Zero) # as for looking at another screen
    # Windows makes it in the folder of the person, whatever the environment says.
    $container = "$([Environment]::GetFolderPath('LocalApplicationData'))\Packages\deskweave.view"
    if (!(Test-Path $container)) { throw 'the container of the view was not made' }
    $null = Start-Process "$place\uninstall.exe"
    $page = Get-Page
    Press $page (Wait-Until 'the box' { $box = [Win]::Child($page, '&Delete'); if ($box -ne [IntPtr]::Zero) { $box } })
    Start-Sleep -Milliseconds 300
    Press $page ([Win]::GetDlgItem($page, 1))
    Wait-Until 'all is gone' { !(Test-Path $place) -and !(Test-Path $settings) -and !(Test-Path $key) -and !(Get-Uninstaller) } | Out-Null
    if ((Get-ItemProperty $run).$name -ne '"C:\elsewhere\deskweaved.exe"') { throw 'the start at login of another copy is gone' }
    if (!(Test-Path "$folder\elsewhere\mine.txt")) { throw 'it deleted something outside of its folders' }
    if (Get-Ours) { throw 'it still runs' }
    if (Test-Path $container) { throw 'the container of the view is still there' }
    Step 'good'
} catch {
    "FAILED while ${now}: $_" | Out-Host
    $_.ScriptStackTrace | Out-Host
    Get-ChildItem -Recurse $place, $settings -ErrorAction Ignore | ForEach-Object FullName | Out-Host
    Get-Process deskweave*, *uninst*, Un* | Format-Table Id, Path | Out-Host
    $null = Save-Picture ([Win]::GetDesktopWindow()) failed
    throw
} finally {
    if ($service) { $service.Kill() }
    Get-Ours | ForEach-Object { $_.Kill() }
    [Win]::HighContrast($false)
}
