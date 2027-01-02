param(
    [Parameter(Mandatory=$true)][string]$Command,
    [int]$TimeoutSec = 600,
    [ValidateSet('Highest','Limited')][string]$RunLevel = 'Highest',
    [switch]$Detach,
    [switch]$RequireIdle
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
# Windows Home doesn't ship query.exe. The displayed state and session
# names also depend on the Windows language. Ask Windows for the physical
# console and validate its current user, connection state and protocol.
if (-not ('EternalMonitorConsole' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
public static class EternalMonitorConsole {
    [DllImport("kernel32.dll")] static extern uint WTSGetActiveConsoleSessionId();
    [DllImport("wtsapi32.dll", SetLastError=true)]
    static extern bool WTSQuerySessionInformationW(IntPtr server, uint id, Field field, out IntPtr buffer, out int bytes);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr buffer);
    enum Field { User = 5, Domain = 7, State = 8, Protocol = 16 }
    static T Read<T>(uint id, Field field, int min, Func<IntPtr, T> convert) {
        IntPtr p;
        int bytes;
        if (!WTSQuerySessionInformationW(IntPtr.Zero, id, field, out p, out bytes))
            throw new Win32Exception();
        try {
            if (p == IntPtr.Zero || bytes < min) throw new InvalidOperationException("Missing console information");
            return convert(p);
        } finally { WTSFreeMemory(p); }
    }
    public static bool Matches(uint id, int state, short protocol, string user, string domain, string current) {
        const int active = 0, console = 0;
        return id != 0 && id != uint.MaxValue && state == active && protocol == console &&
            !String.IsNullOrWhiteSpace(user) && !String.IsNullOrWhiteSpace(domain) &&
            String.Equals(domain + "\\" + user, current, StringComparison.OrdinalIgnoreCase);
    }
    public static uint Current() {
        uint id = WTSGetActiveConsoleSessionId();
        if (id != 0 && id != uint.MaxValue) {
            using (var self = WindowsIdentity.GetCurrent()) {
                if (Matches(id,
                    Read<int>(id, Field.State, 4, Marshal.ReadInt32),
                    Read<short>(id, Field.Protocol, 2, Marshal.ReadInt16),
                    Read<string>(id, Field.User, 2, Marshal.PtrToStringUni),
                    Read<string>(id, Field.Domain, 2, Marshal.PtrToStringUni), self.Name)) return id;
            }
        }
        throw new InvalidOperationException("An active console session for the current user is required; RDP sessions are not suitable.");
    }
}
'@
}
$consoleId = [EternalMonitorConsole]::Current()
Write-Output "Active local console session $consoleId"
# Validate actual input idle time inside that same interactive session,
# immediately before the requested command is allowed to run.
if ($TimeoutSec -lt 1) { throw 'TimeoutSec must be positive' }
$id = (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0,8)
$job = Join-Path $root "jobs\$id"
$task = "EM-$id"
New-Item -ItemType Directory -Force $job | Out-Null
$template = @'
$ErrorActionPreference = 'Stop'
$env:TEMP = '__ROOT__\temp'
$env:TMP = $env:TEMP
Set-Location '__ROOT__'
$job = '__JOB__'
$task = '__TASK__'
$code = 0
$PID | Set-Content "$job\pid.txt"
Start-Transcript -Path "$job\transcript.txt" -Force | Out-Null
try {
    $global:LASTEXITCODE = 0
    $sessionId = [System.Diagnostics.Process]::GetCurrentProcess().SessionId
    if ($sessionId -ne __SESSION_ID__) { throw 'Task did not start in the expected console session' }
    if (__REQUIRE_IDLE__) {
        Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class EMInputIdle {
    [StructLayout(LayoutKind.Sequential)] struct LASTINPUTINFO { public uint cbSize; public uint dwTime; }
    [DllImport("user32.dll", SetLastError=true)] static extern bool GetLastInputInfo(ref LASTINPUTINFO info);
    public static double Seconds() {
        var info = new LASTINPUTINFO { cbSize = 8 };
        if (!GetLastInputInfo(ref info)) throw new System.ComponentModel.Win32Exception();
        return unchecked((uint)Environment.TickCount - info.dwTime) / 1000.0;
    }
}
"@
        $idleSeconds = [EMInputIdle]::Seconds()
        "Console preflight: session=$sessionId idle_seconds=$idleSeconds" | Set-Content "$job\preflight.txt"
        if ($idleSeconds -lt 120) { throw 'The console has been idle for less than two minutes. Retry when it is free.' }
    }
    'ready' | Set-Content "$job\ready.txt"
    & {
__COMMAND__
    } *> "$job\out.txt"
    if ($LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }
} catch {
    $_ | Out-String | Add-Content "$job\out.txt"
    $code = 1
} finally {
    # Record the completed command before flushing the diagnostic transcript.
    # A slow transcript writer must not hide a successful host shutdown.
    $code | Set-Content "$job\exit.txt"
    Stop-Transcript | Out-Null
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
}
exit $code
'@
$requireIdleLiteral = if ($RequireIdle) { '$true' } else { '$false' }
New-Item -ItemType Directory -Force (Join-Path $root 'temp') | Out-Null
$script = $template.Replace('__ROOT__',$root).Replace('__JOB__',$job).Replace('__TASK__',$task).Replace('__COMMAND__',$Command).Replace('__SESSION_ID__',$consoleId.ToString()).Replace('__REQUIRE_IDLE__',$requireIdleLiteral)
$script | Set-Content -Encoding UTF8 (Join-Path $job 'run.ps1')
$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$job\run.ps1`""
$principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel $RunLevel
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds $TimeoutSec) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
# Task Scheduler defaults to background priority 7. Interactive capture and
# input must run at the same Normal priority as an app launched from Explorer.
$settings.Priority = 4
try {
    Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    if ($RunLevel -eq 'Limited') {
        # Registration uses the elevated SSH token. Give only DELETE to the
        # same user so its Limited worker can remove this temporary task.
        # Retain every existing ACE; do not grant permission to edit the task.
        $service = New-Object -ComObject 'Schedule.Service'
        $service.Connect()
        $registered = $service.GetFolder('\').GetTask($task)
        $acl = [System.Security.AccessControl.RawSecurityDescriptor]::new($registered.GetSecurityDescriptor(4))
        $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
        $deleteAce = [System.Security.AccessControl.CommonAce]::new('None','AccessAllowed',0x10000,$sid,$false,$null)
        $acl.DiscretionaryAcl.InsertAce($acl.DiscretionaryAcl.Count,$deleteAce)
        $registered.SetSecurityDescriptor($acl.GetSddlForm('Access'),0x10)
    }
    Start-ScheduledTask -TaskName $task
} catch {
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    throw
}
Write-Output "EM_JOB=$id"
Write-Output "EM_PATH=$job"
$startupDeadline = (Get-Date).AddSeconds([Math]::Min($TimeoutSec,30))
try {
    while (!(Test-Path "$job\ready.txt") -and !(Test-Path "$job\exit.txt")) {
        if ((Get-Date) -gt $startupDeadline) { throw "Interactive preflight timed out; evidence: $job" }
        Start-Sleep -Milliseconds 200
    }
    if (Test-Path "$job\preflight.txt") { Get-Content "$job\preflight.txt" }
} catch {
    Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    throw
}
if ($Detach -and (Test-Path "$job\ready.txt")) { return }
$deadline = (Get-Date).AddSeconds($TimeoutSec)
try {
    while (!(Test-Path "$job\exit.txt")) {
        if ((Get-Date) -gt $deadline) {
            Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
            throw "Interactive job timed out; evidence: $job"
        }
        Start-Sleep -Milliseconds 200
    }
    Get-Content "$job\out.txt"
    $code = [int](Get-Content "$job\exit.txt")
    if ($code -ne 0) { throw "Interactive job failed with exit $code; evidence: $job" }
} finally {
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
}
