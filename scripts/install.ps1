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

# --- Explorer integration ------------------------------------------------------
# Per-user only, no admin. This adds "Open with glyph" to the file context
# menu and registers glyph in the standard Open With list. It deliberately
# does not steal default file associations.
$exe = Join-Path $destDir "glyph.exe"
$cmd = "`"$exe`" `"%1`""

$appKey = "HKCU:\Software\Classes\Applications\glyph.exe"
New-Item -Path "$appKey\shell\open\command" -Force | Out-Null
Set-ItemProperty -Path $appKey -Name "FriendlyAppName" -Value "glyph"
Set-Item -Path "$appKey\shell\open\command" -Value $cmd
New-Item -Path "$appKey\DefaultIcon" -Force | Out-Null
Set-Item -Path "$appKey\DefaultIcon" -Value "$icoPath,0"

$menuKey = "HKCU:\Software\Classes\*\shell\OpenWithGlyph"
New-Item -Path "$menuKey\command" -Force | Out-Null
Set-Item -Path $menuKey -Value "Open with glyph"
Set-ItemProperty -Path $menuKey -Name "Icon" -Value "$icoPath,0"
Set-Item -Path "$menuKey\command" -Value $cmd

Write-Host "Installed:"
Write-Host "  $destDir\glyph.exe"
Write-Host "  Desktop\glyph.lnk"
Write-Host "  Start Menu\glyph.lnk"
Write-Host "  Explorer: Open with glyph"
