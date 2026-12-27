<#
.SYNOPSIS
  The strip stands on the taskbar after every change of the scaling (100%, 150% and back), also with a taskbar that hides.

.DESCRIPTION
  Windows reports a new scaling to the window, and the window library of the app then moves the strip once more. When that
  came after the app had placed it, the strip used to stay there, 34 to 84 px too high. It needs an unlucky moment, so after
  every change this script also moves the strip away itself: with the usual taskbar silently, so the app has to notice by its
  look every 5 seconds, and with the taskbar that hides together with the message of a display change, which has to be faster.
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
  // Up by so many px, and WM_DISPLAYCHANGE after it if wanted. False when the strip did not move.
  public static bool Nudge(IntPtr h, int up, bool say) {
    int[] r = Rect(h); SetWindowPos(h, IntPtr.Zero, r[0], r[1] - up, 0, 0, 0x15); bool moved = Rect(h)[1] == r[1] - up;
    if (say) PostMessageW(h, 0x7E, new IntPtr(32), IntPtr.Zero);
    return moved;
  }
  // ABM_SETSTATE: 1 hides the taskbar by itself, 2 is the usual one.
  public static void Taskbar(int state) { APPBARDATA d = new APPBARDATA(); d.size = Marshal.SizeOf(typeof(APPBARDATA)); d.h = FindWindowW("Shell_TrayWnd", null); d.state = new IntPtr(state); SHAppBarMessage(10, ref d); }
}
'@
[BhRescale]::Aware()
$script:Fails = 0
# On the bottom edge of the area that programs may use, over its whole width, 112 px high at 100%. It has so many seconds to
# get there, and then it has to stay.
function Check([string]$what, [int]$percent, [int]$seconds) {
  $end = (Get-Date).AddSeconds($seconds)
  do {
    Start-Sleep -Milliseconds 100
    $r = [BhRescale]::Rect($Strip); $w = [BhRescale]::Work($Strip)
    $ok = $r[0] -eq $w[0] -and $r[2] -eq $w[2] -and ($r[1] + $r[3]) -eq ($w[1] + $w[3]) -and $r[3] -eq 112 * $percent / 100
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
  foreach ($i in 1..60) { if (Get-Content $env:BUSYHOLM_TEST_LOG -ErrorAction SilentlyContinue | Where-Object { $_ -match '"strip_visibility"' -and $_ -match '"visible":true' }) { break }; Start-Sleep -Milliseconds 500 }
  Start-Sleep -Seconds 6   # past the first look, so the start itself does not put the strip back
  foreach ($bar in 'at the bottom', 'hides by itself') {
    if ($bar -ne 'at the bottom') { [BhRescale]::Taskbar(1); Start-Sleep -Seconds 2 }
    foreach ($percent in 100, 150, 100) {
      Scale $percent
      Check "taskbar $bar, $percent%" $percent 8
      $say = $bar -ne 'at the bottom'
      if (-not [BhRescale]::Nudge($Strip, 34, $say)) { throw 'the strip did not let itself be moved' }
      Check "taskbar $bar, $percent%, after the strip was moved $(if ($say) { 'and a message sent' } else { 'silently' })" $percent $(if ($say) { 3 } else { 8 })
    }
  }
} finally {
  [BhRescale]::Taskbar(2); Scale 100
  if (-not $App.HasExited) { Stop-Process -Id $App.Id -Force }
}
Write-Host "rescale: $script:Fails failed"
exit $(if ($script:Fails) { 1 } else { 0 })
