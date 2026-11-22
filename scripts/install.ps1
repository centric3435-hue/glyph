# Installs glyph as a pinnable Windows app:
#   - exe  -> %LOCALAPPDATA%\Programs\glyph\glyph.exe
#   - icon -> assets\icon.ico (multi-resolution)
#   - shortcuts -> Desktop and Start Menu (old "hush" ones removed)
# Run from the repo after `cargo build --release`.

$ErrorActionPreference = "Stop"

$repo   = Split-Path -Parent $PSScriptRoot
$srcExe = Join-Path $repo "target\release\glyph-app.exe"
$srcIco = Join-Path $repo "assets\icon.ico"
if (-not (Test-Path $srcExe)) {
    Write-Error "glyph-app.exe not found - run 'cargo build --release' first"
}
if (-not (Test-Path $srcIco)) {
    Write-Error "assets\icon.ico not found"
}

$destDir = Join-Path $env:LOCALAPPDATA "Programs\glyph"
New-Item -ItemType Directory -Force $destDir | Out-Null
Copy-Item $srcExe (Join-Path $destDir "glyph.exe") -Force
$icoPath = Join-Path $destDir "glyph.ico"
Copy-Item $srcIco $icoPath -Force

# --- shortcuts ----------------------------------------------------------------
$ws = New-Object -ComObject WScript.Shell

$desktop   = [Environment]::GetFolderPath("Desktop")
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"

# Remove the pre-rename shortcuts so there is only one glyph.
foreach ($old in (Join-Path $desktop "hush.lnk"), (Join-Path $startMenu "hush.lnk")) {
    if (Test-Path $old) { Remove-Item $old -Force }
}

foreach ($dir in $desktop, $startMenu) {
    $lnk = $ws.CreateShortcut((Join-Path $dir "glyph.lnk"))
    $lnk.TargetPath       = (Join-Path $destDir "glyph.exe")
    $lnk.IconLocation     = "$icoPath,0"
    $lnk.WorkingDirectory = $env:USERPROFILE
    $lnk.Description      = "glyph - minimal code editor"
    $lnk.Save()
}

Write-Host "Installed:"
Write-Host "  $destDir\glyph.exe"
Write-Host "  Desktop\glyph.lnk"
Write-Host "  Start Menu\glyph.lnk"
