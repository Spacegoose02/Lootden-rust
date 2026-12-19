# Measures the native desktop app on Windows: time to first painted frame, click
# latency (time from a mouse click until the window's pixels change), memory and CPU.
# Usage: scripts/measure-desktop.ps1 [-Exe target/release/lootden-desktop.exe] [-Server http://localhost:8080]
# Moves the real mouse and clicks inside the app window; don't touch the PC while it runs.
param(
    [string]$Exe = "target/release/lootden-desktop.exe",
    [string]$Server = "http://localhost:8080",
    [string]$OutDir = "docs/phase-0"
)
$ErrorActionPreference = "Stop"
trap { if ($proc) { $proc | Stop-Process -ErrorAction SilentlyContinue }; throw $_ }
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hh, uint f);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  // The visible window titled LootDen that belongs to this process.
  public static IntPtr AppWindow(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      var sb = new System.Text.StringBuilder(64); GetWindowText(h, sb, 64);
      if (p == pid && IsWindowVisible(h) && sb.ToString() == "LootDen") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  public static int[] Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new int[] { r.L, r.T, r.R, r.B }; }
}
"@
[W]::SetProcessDPIAware() | Out-Null

function Get-Shot($rect) {
    $w = $rect.R - $rect.L; $h = $rect.B - $rect.T
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($rect.L, $rect.T, 0, 0, $bmp.Size)
    $g.Dispose()
    $bmp
}
# A cheap fingerprint: a 24x24 grid of pixels from the client area.
function Get-Print($bmp) {
    $sb = New-Object System.Text.StringBuilder
    for ($y = 1; $y -le 24; $y++) { for ($x = 1; $x -le 24; $x++) {
        $p = $bmp.GetPixel([int]($bmp.Width * $x / 25), [int]($bmp.Height * $y / 25))
        [void]$sb.Append($p.ToArgb())
    } }
    $sb.ToString()
}
function Get-Distinct($bmp) {
    $set = @{}
    for ($y = 1; $y -le 24; $y++) { for ($x = 1; $x -le 24; $x++) {
        $set[$bmp.GetPixel([int]($bmp.Width * $x / 25), [int]($bmp.Height * $y / 25)).ToArgb()] = 1
    } }
    $set.Count
}
# Waits until the window stops changing; returns ms from $since to the first frame
# of the settled picture.
function Wait-Settled($rect, $sw, [int]$quietMs = 1500, [int]$timeoutMs = 60000) {
    $last = $null; $lastChange = 0
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $bmp = Get-Shot $rect; $p = Get-Print $bmp; $bmp.Dispose()
        if ($p -ne $last) { $last = $p; $lastChange = $sw.ElapsedMilliseconds }
        elseif ($sw.ElapsedMilliseconds - $lastChange -ge $quietMs) { return $lastChange }
    }
    return -1
}
function Wait-Change($rect, $sw, $before, [int]$timeoutMs = 30000) {
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $bmp = Get-Shot $rect; $p = Get-Print $bmp; $bmp.Dispose()
        if ($p -ne $before) { return $sw.ElapsedMilliseconds }
    }
    return -1
}
function Save-Shot($rect, $name) {
    $bmp = Get-Shot $rect; $bmp.Save((Join-Path $OutDir $name), [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
}
# Hover first and let hover effects finish, so the timed change is the click's own.
function Set-Pointer($rect, [double]$fx, [double]$fy) {
    [W]::SetCursorPos([int]($rect.L + ($rect.R - $rect.L) * $fx), [int]($rect.T + ($rect.B - $rect.T) * $fy))
    Start-Sleep -Milliseconds 700
}
function Click() {
    [W]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); [W]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}
# winit reads the physical key from the scan code, so send one (arrows are extended keys).
function Key([byte]$vk, [byte]$scan, [uint32]$ext = 0) {
    [W]::keybd_event($vk, $scan, $ext, [UIntPtr]::Zero); [W]::keybd_event($vk, $scan, $ext -bor 2, [UIntPtr]::Zero)
}
function Get-Print-Now($rect) { $b = Get-Shot $rect; $p = Get-Print $b; $b.Dispose(); $p }

$results = [ordered]@{}
$sw = [Diagnostics.Stopwatch]::StartNew()
$proc = Start-Process -FilePath $Exe -ArgumentList $Server -PassThru
# This process's own visible window (another LootDen window may be open).
$h = [IntPtr]::Zero
while ($h -eq [IntPtr]::Zero -and $sw.ElapsedMilliseconds -lt 30000) { $h = [W]::AppWindow($proc.Id); Start-Sleep -Milliseconds 5 }
$results.windowMs = $sw.ElapsedMilliseconds
# A fixed size and place, topmost, so screenshots are comparable and nothing else is captured.
[W]::SetWindowPos($h, [IntPtr](-1), 100, 100, 1400, 900, 0x0040) | Out-Null
[W]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 50
$r = [W]::Rect($h)
Write-Host "window at $($r -join ',')"
$rect = [pscustomobject]@{ L = $r[0] + 10; T = $r[1] + 40; R = $r[2] - 10; B = $r[3] - 10 }
# First paint with content: the window shows more than a handful of colours.
while ($sw.ElapsedMilliseconds -lt 60000) {
    $b = Get-Shot $rect; $n = Get-Distinct $b; $b.Dispose()
    if ($n -gt 12) { break }
}
$results.firstContentMs = $sw.ElapsedMilliseconds
$results.settledMs = Wait-Settled $rect $sw
Save-Shot $rect "native-gpu-library.png"

# Mouse: open the first card (top-left of the grid), then back with the "← Library" button.
Set-Pointer $rect 0.07 0.35; $before = Get-Print-Now $rect; $sw.Restart(); Click
$results.clickOpenGameMs = Wait-Change $rect $sw $before
$results.clickOpenGameSettledMs = Wait-Settled $rect $sw 1000
Save-Shot $rect "native-gpu-game.png"
Set-Pointer $rect 0.06 0.125; $before = Get-Print-Now $rect; $sw.Restart(); Click
$results.clickBackMs = Wait-Change $rect $sw $before
[void](Wait-Settled $rect $sw 800)

# Park the mouse outside the grid so hover doesn't move the selection.
Set-Pointer $rect 0.95 0.95
# Keyboard: Right moves the selection, Enter opens, Escape goes back.
$before = Get-Print-Now $rect; $sw.Restart(); Key 0x27 0x4D 1
$results.keyRightMs = Wait-Change $rect $sw $before 5000
[void](Wait-Settled $rect $sw 600)
$before = Get-Print-Now $rect; $sw.Restart(); Key 0x28 0x50 1
$results.keyDownMs = Wait-Change $rect $sw $before 5000
[void](Wait-Settled $rect $sw 600)
Save-Shot $rect "native-gpu-keyboard-selection.png"
$before = Get-Print-Now $rect; $sw.Restart(); Key 0x0D 0x1C
$results.keyEnterMs = Wait-Change $rect $sw $before 5000
[void](Wait-Settled $rect $sw 800)
$before = Get-Print-Now $rect; $sw.Restart(); Key 0x1B 0x01
$results.keyEscMs = Wait-Change $rect $sw $before 5000
[void](Wait-Settled $rect $sw 800)

$proc.Refresh()
$results.workingSetMB = [math]::Round($proc.WorkingSet64 / 1MB)
$results.privateMB = [math]::Round($proc.PrivateMemorySize64 / 1MB)
$results.cpuSeconds = [math]::Round($proc.TotalProcessorTime.TotalSeconds, 2)
$results.pid = $proc.Id
[W]::SetWindowPos($h, [IntPtr](-2), 0, 0, 0, 0, 0x0003) | Out-Null
$proc | Stop-Process
$results | ConvertTo-Json




