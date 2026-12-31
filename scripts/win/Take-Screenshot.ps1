param([Parameter(Mandatory=$true)][string]$Path, [switch]$VirtualDisplay)
$ErrorActionPreference = 'Stop'
if (![Environment]::UserInteractive -or (Get-Process -Id $PID).SessionId -eq 0) {
    throw 'Screenshot must run inside the interactive console session'
}
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$source = @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class EMScreenshotDpi {
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    public static string Title(IntPtr window) {
        var text = new StringBuilder(256);
        GetWindowText(window, text, text.Capacity);
        return text.ToString();
    }
}
'@
if ($VirtualDisplay) { $source += (& (Join-Path $PSScriptRoot 'Virtual-Monitor.ps1')) }
Add-Type -TypeDefinition $source
New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
Remove-Item -LiteralPath $Path -ErrorAction SilentlyContinue
# PowerShell is only system-DPI-aware, so a monitor at another scale, such as
# the iPad's virtual display at 125%, was measured and captured too small.
# Per-monitor v2 awareness gives every monitor's full physical pixels.
if ([EMScreenshotDpi]::SetThreadDpiAwarenessContext([IntPtr](-4)) -eq [IntPtr]::Zero) {
    throw 'Could not make the screenshot thread per-monitor DPI aware'
}
$session = (Get-Process -Id $PID).SessionId

if (!$VirtualDisplay) {
    $rect = [Windows.Forms.SystemInformation]::VirtualScreen
    $bitmap = New-Object Drawing.Bitmap $rect.Width,$rect.Height
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($rect.Location, [Drawing.Point]::Empty, $rect.Size)
        $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
        Write-Host "Screenshot: $Path $($rect.Width)x$($rect.Height) session=$session"
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
    return
}

# The virtual display row never reads the desktop: it renders only the
# verified test pattern window, and saves it only after checking that the
# window, its screen, the topology and the pattern were the same throughout.
$root = Split-Path -Parent $PSScriptRoot
function Get-PatternTarget {
    $lines = @((Get-Content -LiteralPath (Join-Path $root 'pattern.display') -ErrorAction Stop) | Where-Object { $_ })
    $record = Get-Content -LiteralPath (Join-Path $root 'pattern.pid.json') -Raw | ConvertFrom-Json
    if ($lines.Count -ne 3 -or [string]$record.id -ne $lines[2]) { throw 'The test pattern marker does not name the running pattern' }
    $process = Get-Process -Id ([int]$record.id)
    if ($process.Path -ne $record.path -or $process.StartTime.ToUniversalTime().Ticks.ToString() -ne $record.start -or
        $process.SessionId -ne $session) { throw 'The test pattern process identity or session changed' }
    $window = [IntPtr][long]$lines[1]
    [uint32]$owner = 0
    [void][EMScreenshotDpi]::GetWindowThreadProcessId($window, [ref]$owner)
    if (![EMScreenshotDpi]::IsWindow($window) -or ![EMScreenshotDpi]::IsWindowVisible($window) -or
        $owner -ne [uint32]$record.id -or [EMScreenshotDpi]::Title($window) -ne 'EternalMonitor test pattern') {
        throw 'The test pattern window is not the verified pattern'
    }
    $name = $lines[0]
    $screens = @([Windows.Forms.Screen]::AllScreens | Where-Object { [EMVirtualMonitor]::IsVirtual($_.DeviceName) })
    $shown = [Windows.Forms.Screen]::FromHandle($window)
    $rect = New-Object EMScreenshotDpi+Rect
    if (![EMScreenshotDpi]::GetWindowRect($window, [ref]$rect)) { throw 'Could not read the test pattern window bounds' }
    $bounds = [Drawing.Rectangle]::FromLTRB($rect.Left, $rect.Top, $rect.Right, $rect.Bottom)
    if ($screens.Count -ne 1 -or $screens[0].DeviceName -ne $name -or $shown.DeviceName -ne $name -or
        $shown.Bounds -ne $bounds -or ![EMVirtualMonitor]::IsVirtual($name)) {
        throw 'The test pattern is not alone on the one active virtual display'
    }
    [pscustomobject]@{ Window = $window; Name = $name; Bounds = $bounds
                       Monitors = ([EMVirtualMonitor]::MonitorIds($name) -join ';') }
}

function Test-Pattern($bitmap) {
    # Pattern-Window.ps1's quadrants. Several samples in each quadrant, below
    # the frame counter, so the moving amber stripe cannot hide one.
    $expected = @(@(210,40,50), @(35,180,80), @(40,70,210), @(180,180,180))
    for ($i = 0; $i -lt 4; $i++) {
        $x0 = ($i % 2) * $bitmap.Width / 2; $y = [int](([math]::Floor($i / 2) + 0.5) * $bitmap.Height / 2)
        $matched = 0
        foreach ($share in 0.2, 0.35, 0.5, 0.65, 0.8) {
            $pixel = $bitmap.GetPixel([int]($x0 + $share * $bitmap.Width / 2), $y)
            if ([math]::Abs($pixel.R - $expected[$i][0]) -le 40 -and [math]::Abs($pixel.G - $expected[$i][1]) -le 40 -and
                [math]::Abs($pixel.B - $expected[$i][2]) -le 40) { $matched++ }
        }
        if ($matched -lt 3) { throw "The captured window does not show the test pattern (quadrant $i)" }
    }
}

$before = Get-PatternTarget
$bitmap = New-Object Drawing.Bitmap $before.Bounds.Width,$before.Bounds.Height
$graphics = [Drawing.Graphics]::FromImage($bitmap)
try {
    $dc = $graphics.GetHdc()
    try {
        # PW_RENDERFULLCONTENT: the window's own content, never what covers it.
        $rendered = [EMScreenshotDpi]::PrintWindow($before.Window, $dc, 2)
    } finally { $graphics.ReleaseHdc($dc) }
    if (!$rendered) { throw 'Could not render the test pattern window' }
    $after = Get-PatternTarget
    if ($after.Window -ne $before.Window -or $after.Name -ne $before.Name -or $after.Bounds -ne $before.Bounds -or
        $after.Monitors -ne $before.Monitors) {
        throw 'The virtual display or the test pattern changed during the screenshot'
    }
    Test-Pattern $bitmap
    $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    Write-Host "Screenshot: $Path $($bitmap.Width)x$($bitmap.Height) window=$($before.Window) display=$($before.Name) monitor=$($before.Monitors) session=$session"
} finally { $graphics.Dispose(); $bitmap.Dispose() }
