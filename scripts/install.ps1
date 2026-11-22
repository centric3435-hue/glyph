# Installs hush as a pinnable Windows app:
#   - exe   -> %LOCALAPPDATA%\Programs\hush\hush.exe
#   - icon  -> generated from the theme colors
#   - shortcuts -> Desktop and Start Menu
# Run from the repo root after `cargo build --release`.

$ErrorActionPreference = "Stop"

$repo    = Split-Path -Parent $PSScriptRoot
$srcExe  = Join-Path $repo "target\release\hush-app.exe"
if (-not (Test-Path $srcExe)) {
    Write-Error "hush-app.exe not found ??? run `cargo build --release` first"
}

$destDir = Join-Path $env:LOCALAPPDATA "Programs\hush"
New-Item -ItemType Directory -Force $destDir | Out-Null
Copy-Item $srcExe (Join-Path $destDir "hush.exe") -Force

# --- icon: dark rounded square, calm teal "h" --------------------------------
Add-Type -AssemblyName System.Drawing
$size = 256
$bmp = New-Object System.Drawing.Bitmap($size, $size)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAlias
$g.Clear([System.Drawing.Color]::FromArgb(255, 16, 18, 22))          # bg  #101216
$brush = New-Object System.Drawing.SolidBrush(
    [System.Drawing.Color]::FromArgb(255, 143, 188, 187))            # teal #8FBCBB
$font = New-Object System.Drawing.Font("Consolas", 150,
    [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
$g.DrawString("h", $font, $brush, 62, 40)

$pngPath = Join-Path $env:TEMP "hush-icon.png"
$bmp.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()

# Wrap the PNG in an ICO container (Vista+ supports PNG payloads).
$png  = [IO.File]::ReadAllBytes($pngPath)
$ms   = New-Object System.IO.MemoryStream
$bw   = New-Object System.IO.BinaryWriter($ms)
$bw.Write([UInt16]0); $bw.Write([UInt16]1); $bw.Write([UInt16]1)     # ICONDIR
$bw.Write([Byte]0);  $bw.Write([Byte]0)                             # 256px width/height
$bw.Write([Byte]0);  $bw.Write([Byte]0)                             # colors, reserved
$bw.Write([UInt16]1); $bw.Write([UInt16]32)                         # planes, bpp
$bw.Write([UInt32]$png.Length)                                      # data size
$bw.Write([UInt32]22)                                               # data offset
$bw.Write($png); $bw.Flush()
$icoPath = Join-Path $destDir "hush.ico"
[IO.File]::WriteAllBytes($icoPath, $ms.ToArray())
$bw.Dispose(); $ms.Dispose()

# --- shortcuts ----------------------------------------------------------------
$ws = New-Object -ComObject WScript.Shell

$desktop = [Environment]::GetFolderPath("Desktop")
$lnk = $ws.CreateShortcut((Join-Path $desktop "hush.lnk"))
$lnk.TargetPath      = (Join-Path $destDir "hush.exe")
$lnk.IconLocation    = "$icoPath,0"
$lnk.WorkingDirectory = $env:USERPROFILE
$lnk.Description      = "hush ??? minimal code editor"
$lnk.Save()

$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$lnk2 = $ws.CreateShortcut((Join-Path $startMenu "hush.lnk"))
$lnk2.TargetPath      = (Join-Path $destDir "hush.exe")
$lnk2.IconLocation    = "$icoPath,0"
$lnk2.WorkingDirectory = $env:USERPROFILE
$lnk2.Description      = "hush ??? minimal code editor"
$lnk2.Save()

Write-Host "Installed:"
Write-Host "  $destDir\hush.exe"
Write-Host "  Desktop\hush.lnk"
Write-Host "  Start Menu\hush.lnk"
