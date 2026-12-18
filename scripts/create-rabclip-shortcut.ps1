param(
  [string]$ShortcutName = "RabClip"
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$launcher = Join-Path $repoRoot "start-windows.cmd"
$icon = Join-Path $repoRoot "assets\rabclip.ico"
$desktop = [Environment]::GetFolderPath("Desktop")
$shortcutPath = Join-Path $desktop "$ShortcutName.lnk"

if (-not (Test-Path $launcher)) { throw "Missing launcher: $launcher" }
if (-not (Test-Path $icon)) { throw "Missing icon: $icon" }

$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $launcher
$shortcut.WorkingDirectory = $repoRoot
$shortcut.IconLocation = "$icon,0"
$shortcut.Description = "Start the local RabClip app and open it in your browser."
$shortcut.Save()

Write-Host "Created desktop shortcut: $shortcutPath"
