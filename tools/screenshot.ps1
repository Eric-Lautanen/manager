param(
  [string]$Out = "screenshots/app.png",
  [string]$ProcessName = "manager"
)

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WindowCapture {
  public delegate bool EnumWindowsProc(IntPtr hwnd, IntPtr lparam);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lparam);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr insertAfter, int x, int y, int cx, int cy, uint flags);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

$targets = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue | ForEach-Object { [uint32]$_.Id })
$found = [IntPtr]::Zero
$rect = New-Object WindowCapture+RECT
[WindowCapture]::EnumWindows({
  param($hwnd, $lparam)
  if (-not [WindowCapture]::IsWindowVisible($hwnd)) { return $true }
  $pidOfWindow = [uint32]0
  [void][WindowCapture]::GetWindowThreadProcessId($hwnd, [ref]$pidOfWindow)
  if ($targets -contains $pidOfWindow) {
    $r = New-Object WindowCapture+RECT
    if ([WindowCapture]::GetWindowRect($hwnd, [ref]$r) -and ($r.Right - $r.Left) -gt 200) {
      $script:rect = $r
      $script:found = $hwnd
      return $false
    }
  }
  return $true
}, [IntPtr]::Zero) | Out-Null

if ($found -eq [IntPtr]::Zero) { throw "no visible $ProcessName window found" }
[void][WindowCapture]::SetForegroundWindow($found)
# Force above other windows for the capture; restore afterwards.
[void][WindowCapture]::SetWindowPos($found, [IntPtr](-1), 0, 0, 0, 0, 0x0001 -bor 0x0002)
Start-Sleep -Milliseconds 350
$width = $rect.Right - $rect.Left
$height = $rect.Bottom - $rect.Top
$bmp = New-Object System.Drawing.Bitmap($width, $height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size($width, $height)))
$full = [System.IO.Path]::GetFullPath($Out)
$dir = Split-Path -Parent $full
if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
$bmp.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
[void][WindowCapture]::SetWindowPos($found, [IntPtr](-2), 0, 0, 0, 0, 0x0001 -bor 0x0002)
Write-Host "$Out ($width x $height)"
