param([int]$Seconds = 600, [switch]$VirtualDisplay, [string]$DisplayName = '',
      [ValidatePattern('^([a-f0-9]{32})?$')][string]$Owner = '')
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$source = @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Forms;
public class EMTestPattern : Form {
    [DllImport("user32.dll", SetLastError=true)]
    public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm.dll")] static extern uint timeEndPeriod(uint ms);
    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);
    readonly Timer timer = new Timer();
    readonly Stopwatch clock = Stopwatch.StartNew();
    readonly int seconds;
    readonly bool virtualDisplay;
    const string targetFile = @"__ROOT__\pattern.display";
    string targetDevice;
    protected override bool ShowWithoutActivation { get { return virtualDisplay; } }
    long nextCheck;
    long frame = -1;
    public EMTestPattern(int seconds, bool virtualDisplay, string displayName) {
        this.seconds = seconds;
        this.virtualDisplay = virtualDisplay;
        if (virtualDisplay) {
            // A virtual-only test must never put its pattern on the user's
            // primary monitor while the iPad is absent or reconnecting.
            ShowInTaskbar = false;
            Opacity = 0;
            File.Delete(targetFile);
        }
        Text = "EternalMonitor test pattern";
        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        Bounds = Screen.PrimaryScreen.Bounds;
        if (!String.IsNullOrEmpty(displayName)) {
            bool found = false;
            foreach (var screen in Screen.AllScreens) {
                if (String.Equals(screen.DeviceName, displayName, StringComparison.OrdinalIgnoreCase)) {
                    Bounds = screen.Bounds;
                    found = true;
                    break;
                }
            }
            if (!found) throw new InvalidOperationException("Test display is absent: " + displayName);
        }
        TopMost = true;
        DoubleBuffered = true;
        KeyPreview = true;
        KeyDown += delegate(object s, KeyEventArgs e) { if (e.KeyCode == Keys.Escape) Close(); };
        timeBeginPeriod(1);
        if (SetThreadExecutionState(0x80000003) == 0)
            throw new InvalidOperationException("Could not keep the test display awake");
        timer.Interval = 4;
        timer.Tick += delegate {
            if (clock.Elapsed.TotalSeconds >= seconds || File.Exists(@"__ROOT__\__FLAG__")) { Close(); return; }
            if (this.virtualDisplay && clock.ElapsedMilliseconds >= nextCheck) {
                nextCheck = clock.ElapsedMilliseconds + 100;
                // The one screen whose only monitor is the virtual display, by
                // its hardware ID, never by a GDI name another monitor can take.
                // It may be primary; the runner separately requires the
                // physical panel to stay primary.
                Screen target = null;
                foreach (var screen in Screen.AllScreens) {
                    if (EMVirtualMonitor.IsVirtual(screen.DeviceName)) {
                        if (target != null) { target = null; break; }
                        target = screen;
                    }
                }
                if (target == null) { Withdraw(); return; }
                if (Bounds != target.Bounds) { Withdraw(); Bounds = target.Bounds; }
                // Show only once Windows places the window on that screen.
                Screen shown = Screen.FromHandle(Handle);
                if (shown.DeviceName != target.DeviceName || shown.Bounds != Bounds ||
                    !EMVirtualMonitor.IsVirtual(shown.DeviceName)) { Withdraw(); return; }
                if (targetDevice != target.DeviceName) {
                    targetDevice = target.DeviceName;
                    Opacity = 1;
                    // The screenshot verifies this window and screen again.
                    File.WriteAllText(targetFile, targetDevice + "\n" + Handle.ToInt64() + "\n" +
                                      Process.GetCurrentProcess().Id);
                }
            }
            long next = (long)(clock.Elapsed.TotalSeconds * 60);
            if (next != frame) { frame = next; Invalidate(); }
        };
        timer.Start();
    }
    void Withdraw() {
        if (targetDevice == null && Opacity == 0) return;
        Opacity = 0;
        targetDevice = null;
        File.Delete(targetFile);
    }
    protected override void WndProc(ref Message m) {
        // A display change can renumber and move screens: hide at once, before
        // the window can show on a monitor that is not the virtual display.
        if (virtualDisplay && m.Msg == 0x007E) {
            Withdraw();
            nextCheck = clock.ElapsedMilliseconds + 100;
        }
        base.WndProc(ref m);
    }
    protected override void OnPaint(PaintEventArgs e) {
        int w = ClientSize.Width, h = ClientSize.Height;
        Color[] colors = { Color.FromArgb(210,40,50), Color.FromArgb(35,180,80),
                           Color.FromArgb(40,70,210), Color.FromArgb(180,180,180) };
        for (int i = 0; i < 4; i++) {
            using (var brush = new SolidBrush(colors[i]))
                e.Graphics.FillRectangle(brush, (i % 2) * w/2, (i / 2) * h/2, (w+1)/2, (h+1)/2);
        }
        using (var amber = new SolidBrush(Color.FromArgb(255,122,26)))
            e.Graphics.FillRectangle(amber, (int)(frame * 6 % Math.Max(w,1)), 24, Math.Max(w/40,2), h-24);
        e.Graphics.FillRectangle(Brushes.Black, 0, 0, w, 24);
        for (int bit = 0; bit < 24; bit++)
            if ((frame & (1L << bit)) != 0)
                e.Graphics.FillRectangle(Brushes.White, 4+bit*20, 4, 16, 16);
    }
    protected override void OnFormClosed(FormClosedEventArgs e) {
        timer.Stop(); timer.Dispose(); timeEndPeriod(1);
        if (virtualDisplay) File.Delete(targetFile);
        SetThreadExecutionState(0x80000000);
        base.OnFormClosed(e);
    }
}
'@
$source += (& (Join-Path $PSScriptRoot 'Virtual-Monitor.ps1'))
$flag = if ($Owner) { "pattern.$Owner.stop" } else { 'pattern.stop' }
Add-Type -TypeDefinition $source.Replace('__ROOT__', $root).Replace('__FLAG__', $flag) -ReferencedAssemblies System.Windows.Forms,System.Drawing
# Match capture dimensions in physical pixels, including secondary screens
# with a different scale from the primary monitor. PowerShell is system-aware.
if ([EMTestPattern]::SetThreadDpiAwarenessContext([IntPtr](-4)) -eq [IntPtr]::Zero) {
    throw "Could not enable per-monitor DPI awareness for the test pattern"
}
[Windows.Forms.Application]::EnableVisualStyles()
# Claim this run before touching the window or its display record. Move
# without replacement so two delayed launches cannot both claim the slot.
$record = Join-Path $root 'pattern.pid.json'
$self = Get-Process -Id $PID
$candidate = "$record.$PID"
try {
    @{owner=$Owner; id=$PID; start=$self.StartTime.ToUniversalTime().Ticks.ToString(); path=$self.Path} |
        ConvertTo-Json | Set-Content $candidate
    [IO.File]::Move($candidate, $record)
} finally {
    Remove-Item $candidate -ErrorAction SilentlyContinue
}
try {
    if (Test-Path (Join-Path $root $flag)) { return }
    $window = New-Object EMTestPattern $Seconds,([bool]$VirtualDisplay),$DisplayName
    try { [Windows.Forms.Application]::Run($window) } finally { $window.Dispose() }
} finally {
    Remove-Item $record -ErrorAction SilentlyContinue
}
