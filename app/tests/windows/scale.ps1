<#
.SYNOPSIS
  Sets the size and the scaling of the first display, for a run of the other scripts at 150%. For a test machine only: it stays.

.EXAMPLE
  powershell -File app\tests\windows\scale.ps1 -Width 1920 -Height 1080 -Percent 150
#>
param([int]$Width = 1920, [int]$Height = 1080, [ValidateSet(100, 125, 150)][int]$Percent = 150)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class BhScale {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string d, int n, byte[] m);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettingsW(byte[] m, uint f);
  [DllImport("user32.dll")] static extern bool SystemParametersInfoW(uint a, int b, IntPtr c, uint f);
  [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(long p, uint f);
  [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr m, int t, out uint x, out uint y);
  public static int Size(int w, int h) {
    byte[] m = new byte[220]; BitConverter.GetBytes((ushort)220).CopyTo(m, 68);              // DEVMODEW.dmSize
    for (int n = 0; EnumDisplaySettingsW(null, n, m); n++)
      if (BitConverter.ToInt32(m, 172) == w && BitConverter.ToInt32(m, 176) == h) return ChangeDisplaySettingsW(m, 0);
    return -100;
  }
  // SPI_SETLOGICALDPIOVERRIDE: steps from the recommended scaling, what the slider in the settings of Windows does.
  public static bool Step(int n) { return SystemParametersInfoW(0x9F, n, IntPtr.Zero, 1); }
  public static uint Dpi() { uint x, y; SetProcessDpiAwarenessContext(new IntPtr(-4)); GetDpiForMonitor(MonitorFromPoint(0, 2), 0, out x, out y); return x; }
}
'@
$r = [BhScale]::Size($Width, $Height)
if ($r -ne 0) { throw "the display does not take ${Width}x$Height ($r)" }
Start-Sleep -Seconds 2
foreach ($step in 0..4) {
  [void][BhScale]::Step($step); Start-Sleep -Seconds 2
  if ([BhScale]::Dpi() -eq 96 * $Percent / 100) { Write-Host "display: ${Width}x$Height at $Percent%"; exit 0 }
}
throw "the display stays at $([BhScale]::Dpi()) dpi"
