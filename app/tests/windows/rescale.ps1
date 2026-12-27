<#
.SYNOPSIS
  The strip stands on the taskbar after every change of the scaling (100%, 150% and back), also with a taskbar that hides.

.DESCRIPTION
  Windows moves a window by itself when the scaling changes. When that comes after the app has placed the strip, the strip
  used to stay there, 34 px too high at 150%. It needs an unlucky moment, so after every change this script also moves the
  strip away itself and sends the message that Windows sends after a change of the display.
  For a test machine only: it changes the display and the taskbar. At the end the scaling is 100% and the taskbar stays.

.EXAMPLE
  powershell -File app\tests\windows\rescale.ps1 -Binary app\src-tauri\target\debug\busyholm.exe
#>
param([Parameter(Mandatory = $true)][string]$Binary, [string]$OutDir = (Join-Path $env:TEMP 'busyholm-rescale'))
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class BhRescale {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int l, t, r, b; }
  [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int size; public RECT all, work; public uint flags; }
  [StructLayout(LayoutKind.Sequential)] struct APPBARDATA { public int size; public IntPtr h; public uint msg, edge; public RECT rc; public IntPtr state; }
  [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowW(string c, string t);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint f);
  [DllImport("user32.dll")] static extern bool GetMonitorInfoW(IntPtr m, ref MONITORINFO i);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int t, uint f);
  [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("shell32.dll")] static extern IntPtr SHAppBarMessage(uint m, ref APPBARDATA d);
  public static void Aware() { SetProcessDpiAwarenessContext(new IntPtr(-4)); }
  public static IntPtr Strip() { return FindWindowW(null, "Busyholm strip"); }
  static int[] Of(RECT r) { return new int[] { r.l, r.t, r.r - r.l, r.b - r.t }; }
  public static int[] Rect(IntPtr h) { RECT r; GetWindowRect(h, out r); return Of(r); }
  public static int[] Work(IntPtr h) { MONITORINFO i = new MONITORINFO(); i.size = Marshal.SizeOf(typeof(MONITORINFO)); GetMonitorInfoW(MonitorFromWindow(h, 1), ref i); return Of(i.work); }
  // Up by so many px, then WM_DISPLAYCHANGE.
  public static void Nudge(IntPtr h, int up) { int[] r = Rect(h); SetWindowPos(h, IntPtr.Zero, r[0], r[1] - up, 0, 0, 0x15); PostMessageW(h, 0x7E, new IntPtr(32), IntPtr.Zero); }
  // ABM_SETSTATE: 1 hides the taskbar by itself, 2 is the usual one.
  public static void Taskbar(int state) { APPBARDATA d = new APPBARDATA(); d.size = Marshal.SizeOf(typeof(APPBARDATA)); d.h = FindWindowW("Shell_TrayWnd", null); d.state = new IntPtr(state); SHAppBarMessage(10, ref d); }
}
'@
[BhRescale]::Aware()
$script:Fails = 0
# On the bottom edge of the area that programs may use, over its whole width. Waits for up to 5 s, and then it has to stay.
function Check([string]$what) {
  $end = (Get-Date).AddSeconds(5)
  do {
    Start-Sleep -Milliseconds 100
    $r = [BhRescale]::Rect($Strip); $w = [BhRescale]::Work($Strip)
    $ok = $r[0] -eq $w[0] -and $r[2] -eq $w[2] -and ($r[1] + $r[3]) -eq ($w[1] + $w[3])
    if ($ok) { Start-Sleep -Milliseconds 900; $r2 = [BhRescale]::Rect($Strip); $ok = ($r -join ',') -eq ($r2 -join ',') }
  } until ($ok -or (Get-Date) -ge $end)
  if (-not $ok) { $script:Fails++ }
  Write-Host ("{0} {1}: strip {2}, usable area {3}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $what, ($r -join ','), ($w -join ','))
}
function Scale([int]$percent) {
  & powershell.exe -NoProfile -File (Join-Path $PSScriptRoot 'scale.ps1') -Percent $percent | Out-Null
  if ($LASTEXITCODE) { throw "no $percent%" }
}
$env:BUSYHOLM_NO_ONBOARDING = '1'; $env:BUSYHOLM_TEST_LOG = Join-Path $OutDir 'app.log'
Scale 100
$App = Start-Process -FilePath $Binary -ArgumentList "--data-dir `"$OutDir\data`" --mock-collector --mock-static --exit-after 300" -PassThru -NoNewWindow -RedirectStandardOutput "$OutDir\out.txt" -RedirectStandardError "$OutDir\err.txt"
try {
  foreach ($i in 1..60) { Start-Sleep -Milliseconds 500; $Strip = [BhRescale]::Strip(); if ($Strip -ne [IntPtr]::Zero) { break } }
  if ($Strip -eq [IntPtr]::Zero) { throw 'the strip never came' }
  foreach ($bar in 'at the bottom', 'hides by itself') {
    if ($bar -ne 'at the bottom') { [BhRescale]::Taskbar(1); Start-Sleep -Seconds 2 }
    foreach ($percent in 100, 150, 100) {
      Scale $percent
      Check "taskbar $bar, $percent%"
      [BhRescale]::Nudge($Strip, 34); Start-Sleep -Milliseconds 50
      Check "taskbar $bar, $percent%, after Windows has moved the strip"
    }
  }
} finally {
  [BhRescale]::Taskbar(2)
  if (-not $App.HasExited) { Stop-Process -Id $App.Id -Force }
}
Write-Host "rescale: $script:Fails failed"
exit $(if ($script:Fails) { 1 } else { 0 })
