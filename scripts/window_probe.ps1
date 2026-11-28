# Inspect the glyph window style (borderless?) and capture it off-screen.
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Win32 {
    [DllImport("user32.dll")] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int idx);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

$p = Get-Process glyph -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { $p = Start-Process "$env:LOCALAPPDATA\Programs\glyph\glyph.exe" -PassThru; Start-Sleep -Seconds 3 }
$h = $p.MainWindowHandle
if ($h -eq [IntPtr]::Zero) { $h = [Win32]::FindWindow($null, "glyph") }
"handle: $h"
$style = [Win32]::GetWindowLong($h, -16)
"style: 0x{0:X8}" -f $style
"WS_CAPTION:    {0}" -f (($style -band 0x00C00000) -ne 0)
"WS_THICKFRAME: {0}" -f (($style -band 0x00040000) -ne 0)
$r = New-Object Win32+RECT
[void][Win32]::GetWindowRect($h, [ref]$r)
"rect: {0},{1} {2}x{3}" -f $r.Left, $r.Top, ($r.Right-$r.Left), ($r.Bottom-$r.Top)

Add-Type -AssemblyName System.Drawing
$w = $r.Right - $r.Left; $hh = $r.Bottom - $r.Top
$bmp = New-Object System.Drawing.Bitmap $w, $hh
$g = [System.Drawing.Graphics]::FromImage($bmp)
$dc = $g.GetHdc()
[void][Win32]::PrintWindow($h, $dc, 2)
$g.ReleaseHdc($dc)
$out = "C:\Users\lucas\dev\glyph\target\autotest\window_borderless.png"
$bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
"saved: $out"
