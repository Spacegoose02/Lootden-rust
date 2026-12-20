# Starts the native desktop app with its test driver on, against a test server, with its own
# settings folder (never the real %APPDATA%\LootDen), so pages can be opened and controller
# presses sent without a person at the PC. Commands go to the drive file, one per line:
#   go /library?view=list      key down      key enter      key back      key lt
# Usage:
#   scripts/drive-desktop.ps1 -Server http://localhost:8099 -Token <api token> [-Config C:\code\lootden-test\appdata]
#   Set-Content $env:TEMP\lootden-drive.txt "go /settings/appearance"
# Screenshots: any window capture tool; scripts/measure-desktop.ps1 for timings.
param(
    [string]$Exe = "target/release/lootden-desktop.exe",
    [string]$Server = "http://localhost:8099",
    [string]$Token = "",
    [string]$Config = "$env:TEMP\lootden-desktop-test",
    [string]$Drive = "$env:TEMP\lootden-drive.txt"
)
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Config | Out-Null
Set-Content $Drive ""
$env:APPDATA = $Config
$env:XDG_CONFIG_HOME = $Config
$env:LOOTDEN_DRIVE = $Drive
if ($Token) { $env:LOOTDEN_TOKEN = $Token }
$p = Start-Process $Exe -ArgumentList $Server -PassThru
"Started lootden-desktop (pid $($p.Id)); drive file: $Drive"
