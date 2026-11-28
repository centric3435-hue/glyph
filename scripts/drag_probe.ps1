# Verify the borderless window can be dragged by its 9px top strip.
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class M {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, IntPtr e);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
$h = (Get-Process glyph | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1).MainWindowHandle
[void][M]::SetForegroundWindow($h)
Start-Sleep -Milliseconds 300
$r = New-Object M+RECT
[void][M]::GetWindowRect($h, [ref]$r)
$before = "$($r.Left),$($r.Top)"
$x = [int](($r.Left + $r.Right) / 2)
$y = $r.Top + 4
[void][M]::SetCursorPos($x, $y)
Start-Sleep -Milliseconds 150
[M]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)   # left down
Start-Sleep -Milliseconds 150
for ($i = 0; $i -lt 12; $i++) { [void][M]::SetCursorPos($x + 8 * $i, $y + 6 * $i); Start-Sleep -Milliseconds 25 }
[M]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)   # left up
Start-Sleep -Milliseconds 400
$r2 = New-Object M+RECT
[void][M]::GetWindowRect($h, [ref]$r2)
"before: $before"
"after:  $($r2.Left),$($r2.Top)"
"moved:  $(([math]::Abs($r2.Left - $r.Left) + [math]::Abs($r2.Top - $r.Top)) -gt 20)"
