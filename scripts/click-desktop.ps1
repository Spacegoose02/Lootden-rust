# Clicks inside the native desktop app's window without moving the real mouse or taking the
# keyboard: posts the mouse messages straight to the window. X and Y are client-area pixels
# (physical pixels, from the window's top-left below the title bar).
# Usage: scripts/click-desktop.ps1 -X 400 -Y 120 [-ProcessId <pid>]
param(
    [Parameter(Mandatory)] [int]$X,
    [Parameter(Mandatory)] [int]$Y,
    [int]$ProcessId = 0
)
$ErrorActionPreference = "Stop"
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class ClickW {
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
}
"@
$p = if ($ProcessId) { Get-Process -Id $ProcessId } else {
    Get-Process lootden-desktop | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1
}
if (-not $p) { throw "lootden-desktop isn't running" }
$h = $p.MainWindowHandle
$lp = [IntPtr](($Y -shl 16) -bor ($X -band 0xFFFF))
# Move next to the spot first: winit drops a move to where the pointer already is, and Blitz
# only finds what is under the pointer again on a move (after a page change it would still
# point at what was there before).
$near = [IntPtr](($Y -shl 16) -bor (($X + 1) -band 0xFFFF))
[ClickW]::PostMessage($h, 0x0200, [IntPtr]0, $near) | Out-Null
Start-Sleep -Milliseconds 30
[ClickW]::PostMessage($h, 0x0200, [IntPtr]0, $lp) | Out-Null   # WM_MOUSEMOVE
Start-Sleep -Milliseconds 50
[ClickW]::PostMessage($h, 0x0201, [IntPtr]1, $lp) | Out-Null   # WM_LBUTTONDOWN
Start-Sleep -Milliseconds 50
[ClickW]::PostMessage($h, 0x0202, [IntPtr]0, $lp) | Out-Null   # WM_LBUTTONUP
