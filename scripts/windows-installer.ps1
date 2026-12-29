# Makes deskweave-windows-x86_64.exe from a folder with the three programs and `licences.txt` (ci.yml shows how to make
# them): windows-installer.ps1 <folder with the programs> <folder for the installer> [version, only for trying an update]
# Nothing is compiled here. NSIS comes from its own page and is not installed.
param([Parameter(Mandatory)][string] $From, [Parameter(Mandatory)][string] $To, [string] $Version)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$limit = 3500000 # raised only in a plan, like the limits of budget.ps1
$nsis = '3.13'
$sum = 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8'

$From = (Resolve-Path $From).Path
$To = (New-Item -ItemType Directory -Force $To).FullName
$root = Split-Path $PSScriptRoot
$name = [regex]::Match((Get-Content -Raw "$root/crates/deskweave-core/src/name.rs"), '(?m)^ *"(.*)"\r?$').Groups[1].Value
if (!$name) { throw 'no name found in name.rs' }
$its = [regex]::Match((Get-Content -Raw "$root/Cargo.toml"), '(?m)^version = "(.*)"\r?$').Groups[1].Value
foreach ($program in 'deskweaved', 'deskweave', 'deskweave-ui') {
    $says = (Get-Item "$From/$program.exe").VersionInfo.ProductVersion
    if ($says -ne $its) { throw "$program.exe is version '$says', and Cargo.toml says '$its'" }
}
& "$env:ProgramFiles\Git\bin\bash.exe" "$root/scripts/check-licences.sh" "$From/licences.txt"
if (!$Version) { $Version = $its }

$folder = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
$files = (New-Item -ItemType Directory "$folder/files").FullName
try {
    curl.exe -sSfL --retry 5 --retry-all-errors --max-time 60 -o "$folder/nsis.zip" "https://downloads.sourceforge.net/project/nsis/NSIS%203/$nsis/nsis-$nsis.zip"
    if ((Get-FileHash "$folder/nsis.zip").Hash -ne $sum) { throw "NSIS $nsis is not the file that we know" }
    Expand-Archive "$folder/nsis.zip" $folder

    Copy-Item "$From/deskweaved.exe", "$From/deskweave.exe", "$From/deskweave-ui.exe", "$From/licences.txt" $files
    Copy-Item "$root/crates/deskweave-ui/ui/font-license.txt" $files
    (Get-Content -Raw "$root/packaging/copyright").Replace('@NAME@', $name) + (Get-Content -Raw "$root/LICENSE") |
        Set-Content -NoNewline "$files/licence.txt"
    $kb = [int]((Get-ChildItem $files | Measure-Object Length -Sum).Sum / 1KB)

    # NSIS knows only bitmaps, and one for each size of the letters: Windows itself would make a smaller one ugly.
    Add-Type -AssemblyName System.Drawing
    foreach ($look in 'light', 'dark') {
        $picture = [Drawing.Image]::FromFile("$root/packaging/windows-installer/$look.png")
        foreach ($percent in 100, 125, 150, 175, 200) {
            $small = [Drawing.Bitmap]::new([int]($picture.Width * $percent / 200), [int]($picture.Height * $percent / 200), 'Format24bppRgb')
            $draw = [Drawing.Graphics]::FromImage($small)
            $draw.InterpolationMode, $draw.PixelOffsetMode = 'HighQualityBicubic', 'HighQuality'
            $edge = [Drawing.Imaging.ImageAttributes]::new()
            $edge.SetWrapMode('TileFlipXY') # else the outermost line is half transparent
            $draw.DrawImage($picture, [Drawing.Rectangle]::new(0, 0, $small.Width, $small.Height), 0, 0, $picture.Width, $picture.Height, 'Pixel', $edge)
            $small.Save("$files/$look-$percent.bmp", 'Bmp')
            $draw.Dispose(); $small.Dispose()
        }
        $picture.Dispose()
    }

    $out = "$folder/deskweave-windows-x86_64.exe"
    & "$folder/nsis-$nsis/makensis.exe" /V2 /WX /INPUTCHARSET UTF8 "/DNAME=$name" "/DVERSION=$Version" "/DFROM=$files" "/DKB=$kb" "/DOUT=$out" "$root/packaging/windows.nsi"
    $bytes = (Get-Item $out).Length
    "installer ${Version}: $bytes bytes, limit $limit. Installed: $kb KB"
    if ($bytes -gt $limit) { throw 'the installer is over its limit' }
    Move-Item -Force $out $To
} finally {
    Remove-Item -Recurse -Force $folder -ErrorAction Ignore # a virus scanner may still look at NSIS
}
