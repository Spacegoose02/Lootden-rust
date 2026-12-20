# Times the native desktop app's start without touching the mouse or keyboard: from starting
# the process to the window, to the first frame with content, and to the drawn page (the
# picture stops changing). Takes screenshots of the window's area, so leave it uncovered.
# Usage: scripts/measure-start.ps1 [-Runs 3] [-Server http://localhost:8099] [-Token <api token>]
#        [-Config C:\code\lootden-test\appdata]   (a test settings folder, never the real one)
param(
    [string]$Exe = "target/release/lootden-desktop.exe",
    [string]$Server = "http://localhost:8099",
    [string]$Token = "",
    [string]$Config = "$env:TEMP\lootden-desktop-test",
    [int]$Runs = 3
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class MS {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public static int[] Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return new int[] { r.L, r.T, r.R, r.B }; }
}
"@
[MS]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force $Config | Out-Null
$env:APPDATA = $Config
$env:XDG_CONFIG_HOME = $Config
if ($Token) { $env:LOOTDEN_TOKEN = $Token }

function Get-Print($rect) {
    $w = $rect[2] - $rect[0] - 20; $h = $rect[3] - $rect[1] - 50
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($rect[0] + 10, $rect[1] + 40, 0, 0, $bmp.Size); $g.Dispose()
    $sb = New-Object System.Text.StringBuilder; $set = @{}
    for ($y = 1; $y -le 24; $y++) { for ($x = 1; $x -le 24; $x++) {
        $c = $bmp.GetPixel([int]($w * $x / 25), [int]($h * $y / 25)).ToArgb()
        [void]$sb.Append($c); $set[$c] = 1
    } }
    $bmp.Dispose()
    [pscustomobject]@{ Print = $sb.ToString(); Colours = $set.Count }
}

for ($i = 1; $i -le $Runs; $i++) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process $Exe -ArgumentList $Server -PassThru
    while ($p.MainWindowHandle -eq 0 -and $sw.ElapsedMilliseconds -lt 20000) { Start-Sleep -Milliseconds 5; $p.Refresh() }
    $window = $sw.ElapsedMilliseconds
    $rect = [MS]::Rect($p.MainWindowHandle)
    $first = -1; $last = $null; $lastChange = 0
    while ($sw.ElapsedMilliseconds -lt 20000) {
        # The window can still be sizing itself just after it appears.
        if ($rect[2] - $rect[0] -lt 200 -or $rect[3] - $rect[1] -lt 200) { $p.Refresh(); $rect = [MS]::Rect($p.MainWindowHandle); continue }
        $s = Get-Print $rect
        if ($first -lt 0 -and $s.Colours -gt 12) { $first = $sw.ElapsedMilliseconds }
        if ($s.Print -ne $last) { $last = $s.Print; $lastChange = $sw.ElapsedMilliseconds }
        elseif ($first -ge 0 -and $sw.ElapsedMilliseconds - $lastChange -ge 1500) { break }
    }
    $p | Stop-Process -Force
    "run ${i}: window $window ms, first content $first ms, page drawn $lastChange ms"
    Start-Sleep -Milliseconds 500
}
