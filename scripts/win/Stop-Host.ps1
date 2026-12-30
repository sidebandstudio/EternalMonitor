# -RequireLive: a test of shutting down a running host. A host that is not
# tracked, or already exited, fails it rather than passing as stopped.
param([switch]$Force, [switch]$RequireLive)
$ErrorActionPreference = 'Stop'
if ($Force -and $RequireLive) { throw 'A live shutdown test is graceful; it cannot use -Force' }
$file = Join-Path (Split-Path -Parent $PSScriptRoot) 'host.pid.json'
if (!(Test-Path $file)) {
    if ($RequireLive) { throw 'No tracked host is running to shut down' }
    return
}
$record = Get-Content $file -Raw | ConvertFrom-Json
$p = Get-Process -Id $record.id -ErrorAction SilentlyContinue
if (!$p -or $p.HasExited) {
    Remove-Item $file
    if ($RequireLive) { throw 'The tracked host had already exited before its shutdown' }
    return
}
if ($p.Path -ne $record.path -or $p.StartTime.ToUniversalTime().Ticks.ToString() -ne $record.start) {
    throw 'The tracked host process identity changed; refusing to stop it'
}
# Retain the handle through exit so Windows still exposes the exit code.
$null = $p.Handle
$graceful = $false
Write-Output ('Stopping verified host PID {0}, window={1}, title={2}' -f $p.Id,$p.MainWindowHandle,$p.MainWindowTitle)
if (!$Force) {
    Add-Type @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class EMHostConsole {
    delegate bool EnumProc(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll", SetLastError=true)] static extern bool PostMessage(IntPtr window, uint message, IntPtr w, IntPtr l);
    // The host's window by its title, also when it is hidden in the system
    // tray: Process.MainWindowHandle then picks another of its windows.
    public static bool CloseWindow(uint pid, string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, data) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner != pid) return true;
            var text = new StringBuilder(256);
            GetWindowText(window, text, text.Capacity);
            if (text.ToString() != title) return true;
            found = window;
            return false;
        }, IntPtr.Zero);
        return found != IntPtr.Zero && PostMessage(found, 0x0010, IntPtr.Zero, IntPtr.Zero);
    }
    [DllImport("kernel32.dll", SetLastError=true)] static extern bool FreeConsole();
    [DllImport("kernel32.dll", SetLastError=true)] static extern bool AttachConsole(uint pid);
    [DllImport("kernel32.dll", SetLastError=true)] static extern bool SetConsoleCtrlHandler(IntPtr handler, bool add);
    [DllImport("kernel32.dll", SetLastError=true)] static extern bool GenerateConsoleCtrlEvent(uint signal, uint group);
    public static bool Stop(uint pid) {
        FreeConsole();
        if (!AttachConsole(pid)) return false;
        try {
            if (!SetConsoleCtrlHandler(IntPtr.Zero,true)) return false;
            return GenerateConsoleCtrlEvent(0,0);
        } finally { FreeConsole(); }
    }
}
'@
    if ([EMHostConsole]::CloseWindow([uint32]$p.Id, 'EternalMonitor')) {
        Write-Output 'Requesting window close'
        $graceful = $true
    } elseif ($p.MainWindowHandle -ne [IntPtr]::Zero) {
        Write-Output 'Requesting main window close'
        $graceful = $p.CloseMainWindow()
    } else {
        Write-Output 'Sending Ctrl+C'
        $graceful = [EMHostConsole]::Stop([uint32]$p.Id)
    }
    Write-Output ('Shutdown signal sent: ' + $graceful)
    if ($graceful) { [void]$p.WaitForExit(10000) }
}
$p.Refresh()
if (!$p.HasExited) {
    & taskkill /PID $p.Id /T /F | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Tracked host cleanup failed' }
    [void]$p.WaitForExit(5000)
    if ($p.HasExited) { Remove-Item $file }
    if (!$Force) { throw 'Graceful host shutdown failed; the tracked process was force-stopped for cleanup' }
} else { Remove-Item $file }
if ($RequireLive -and !$graceful) { throw 'The host exited without receiving the shutdown signal' }
if ($RequireLive -and $p.ExitCode -ne 0) { throw ('The tracked host failed during shutdown, exit ' + $p.ExitCode) }
Write-Output $(if ($Force) { 'Tracked host was killed' } else { 'Tracked host exited gracefully' })
