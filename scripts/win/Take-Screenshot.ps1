param([Parameter(Mandatory=$true)][string]$Path, [switch]$VirtualDisplay)
$ErrorActionPreference = 'Stop'
if (![Environment]::UserInteractive -or (Get-Process -Id $PID).SessionId -eq 0) {
    throw 'Screenshot must run inside the interactive console session'
}
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$source = @'
using System;
using System.Runtime.InteropServices;
public static class EMScreenshotDpi {
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
}
'@
if ($VirtualDisplay) { $source += (& (Join-Path $PSScriptRoot 'Virtual-Monitor.ps1')) }
Add-Type -TypeDefinition $source
New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
# PowerShell is only system-DPI-aware, so a monitor at another scale, such as
# the iPad's virtual display at 125%, was measured and captured too small.
# Per-monitor v2 awareness gives every monitor's full physical pixels.
if ([EMScreenshotDpi]::SetThreadDpiAwarenessContext([IntPtr](-4)) -eq [IntPtr]::Zero) {
    throw 'Could not make the screenshot thread per-monitor DPI aware'
}
$rect = [Windows.Forms.SystemInformation]::VirtualScreen
if ($VirtualDisplay) {
    $marker = Join-Path (Split-Path -Parent $PSScriptRoot) 'pattern.display'
    $name = (Get-Content -LiteralPath $marker -Raw).Trim()
    $target = @([Windows.Forms.Screen]::AllScreens | Where-Object { !$_.Primary -and $_.DeviceName -eq $name })
    if ($target.Count -ne 1 -or ![EMVirtualMonitor]::IsVirtual($name)) {
        throw 'The test pattern has no active virtual screen'
    }
    $rect = $target[0].Bounds
}
$bitmap = New-Object Drawing.Bitmap $rect.Width,$rect.Height
$graphics = [Drawing.Graphics]::FromImage($bitmap)
try {
    $graphics.CopyFromScreen($rect.Location, [Drawing.Point]::Empty, $rect.Size)
    $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    Write-Host "Screenshot: $Path $($rect.Width)x$($rect.Height) session=$((Get-Process -Id $PID).SessionId)"
} finally { $graphics.Dispose(); $bitmap.Dispose() }
