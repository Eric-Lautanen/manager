param(
  [string]$Binary = ".\target\release\manager.exe",
  [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$dest = Join-Path $env:LOCALAPPDATA "Programs\manager"
$exe = Join-Path $dest "manager.exe"
$shortcut = Join-Path ([Environment]::GetFolderPath("Desktop")) "manager.lnk"

if ($Uninstall) {
  Remove-Item -LiteralPath $exe -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath $shortcut -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath $dest -Recurse -Force -ErrorAction SilentlyContinue
  Write-Host "manager uninstalled"
  exit 0
}

if (-not (Test-Path -LiteralPath $Binary)) {
  throw "build first: cargo build --release"
}
New-Item -ItemType Directory -Path $dest -Force | Out-Null
Copy-Item -LiteralPath $Binary -Destination $exe -Force
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut($shortcut)
$link.TargetPath = $exe
$link.WorkingDirectory = $dest
$link.Save()
Write-Host "installed to $exe"
