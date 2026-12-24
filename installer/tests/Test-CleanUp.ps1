# Runs installer/scripts/clean-up.ps1 with a stand-in for the app: it must be started once, as the
# person at this screen, with no more rights than their own desktop has, and its answer must come
# back. No task may stay behind. Needs administrator rights; without anyone signed in, the script has
# to say so.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '..\scripts\clean-up.ps1'
if ([IO.File]::ReadAllText($script) -notmatch 'New-ScheduledTaskPrincipal .*-RunLevel Limited\b') {
    throw 'The script asks for more than the rights this person works with'
}
$task = 'EternalMonitor Clean-up Test'
$root = Join-Path $env:ProgramData ('em clean-up test ' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $root | Out-Null
$app = Join-Path $root 'app.exe'
Add-Type -OutputType WindowsApplication -OutputAssembly $app -TypeDefinition @'
using System; using System.IO; using System.Security.Principal; using System.Threading;
static class App {
    static int Main(string[] args) {
        var me = WindowsIdentity.GetCurrent();
        var folder = AppDomain.CurrentDomain.BaseDirectory;
        var admin = new WindowsPrincipal(me).IsInRole(WindowsBuiltInRole.Administrator);
        File.AppendAllText(folder + "ran.txt", string.Join("|", args) + ";" + me.User + ";" + admin + "\n");
        var answer = File.ReadAllText(folder + "answer.txt");
        if (answer == "hang") Thread.Sleep(Timeout.Infinite);
        return int.Parse(answer);
    }
}
'@
Add-Type -TypeDefinition @'
using System; using System.ComponentModel; using System.Runtime.InteropServices; using System.Security.Principal;
public static class Rights {
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr OpenProcess(int access, bool inherit, int id);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool OpenProcessToken(IntPtr process, int access, out IntPtr token);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    // Whether a process works with administrator rights, asked as the stand-in asks for itself.
    public static bool Admin(int id) {
        IntPtr process = OpenProcess(0x1000, false, id), token;
        if (process == IntPtr.Zero) throw new Win32Exception();
        try {
            if (!OpenProcessToken(process, 0xA, out token)) throw new Win32Exception();
            try { using (var who = new WindowsIdentity(token)) return new WindowsPrincipal(who).IsInRole(WindowsBuiltInRole.Administrator); }
            finally { CloseHandle(token); }
        } finally { CloseHandle(process); }
    }
}
'@
function Run([string]$Answer, [string[]]$More) {
    [IO.File]::WriteAllText("$root\answer.txt", $Answer)
    [IO.File]::WriteAllText("$root\ran.txt", '')
    $said = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -App $app -TaskName $task @More
    if (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue) { throw 'The task is still there' }
    [pscustomobject]@{Code = $LASTEXITCODE; Said = $said -join ' '; Ran = @([IO.File]::ReadAllLines("$root\ran.txt")) }
}
try {
    & icacls.exe $root /grant '*S-1-5-32-545:(OI)(CI)M' /Q | Out-Null
    # Where PowerShell can't run the script, the uninstaller must not take its code for one of the app's.
    $damaged = Join-Path $root 'damaged.ps1'
    [IO.File]::WriteAllText($damaged, 'param([string]$App) if (')
    foreach ($broken in $damaged, (Join-Path $root 'missing.ps1')) {
        cmd.exe /c "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$broken`" -App x >nul 2>&1"
        if ($LASTEXITCODE -in 0, 3) { throw "PowerShell can't run $broken, but says $LASTEXITCODE" }
    }
    $session = (Get-Process -Id $PID).SessionId
    $desktop = Get-Process explorer -ErrorAction SilentlyContinue | Where-Object SessionId -eq $session | Select-Object -First 1
    if (!$desktop) {
        $result = Run '0'
        if ($result.Code -ne 2 -or $result.Ran.Count) { throw "Nobody is signed in, but: $result" }
        $global:LASTEXITCODE = 0
        Write-Output 'PASS: nobody is signed in here, and the script said so. The rest needs a desktop.'
        return
    }
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    # Windows keeps an administrator's rights back until they are asked for, but not with UAC off, and
    # not from its built-in administrator unless FilterAdministratorToken says so.
    $uac = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
    $full = [Rights]::Admin($desktop.Id)
    $facts = "desktop has administrator rights: $full, account ...-$($me.Split('-')[-1]), EnableLUA '$($uac.EnableLUA)', FilterAdministratorToken '$($uac.FilterAdministratorToken)'"
    Write-Output $facts
    if ($full -and $uac.EnableLUA -eq 1 -and !($me -like '*-500' -and $uac.FilterAdministratorToken -ne 1)) {
        throw "This desktop should not have administrator rights: $facts"
    }
    foreach ($case in @(
        @{Answer = '0'; More = @(); Args = '--clean-up'; Code = 0},
        @{Answer = '3'; More = @(); Args = '--clean-up'; Code = 3},
        @{Answer = '1'; More = @(); Args = '--clean-up'; Code = 2},
        @{Answer = '2'; More = @('-Settings'); Args = '--clean-up|settings'; Code = 2},
        @{Answer = '-1073741819'; More = @('-Settings'); Args = '--clean-up|settings'; Code = 2},
        @{Answer = 'hang'; More = @(); Args = '--clean-up'; Code = 2})) {
        $result = Run $case.Answer $case.More
        $parts = "$($result.Ran)" -split ';'
        if ($result.Code -ne $case.Code -or $result.Ran.Count -ne 1 -or $parts[0] -ne $case.Args -or $parts[1] -ne $me) {
            throw "Answer $($case.Answer): $($result | Format-List | Out-String)"
        }
        if ($parts[2] -ne 'False' -and !$full) { throw 'The app ran as administrator, and this desktop does not' }
    }
    if (Get-Process app -ErrorAction SilentlyContinue | Where-Object Path -eq $app) { throw 'The app that hung still runs' }
    # GitHub ends the step with the last program's code, and that one was meant to fail.
    $global:LASTEXITCODE = 0
    Write-Output "PASS: started once as the person here, with no more rights than the desktop, and its answer came back"
} finally {
    # Windows can hold the program for a moment. What stays is a note, never the result.
    foreach ($try in 1..20) {
        Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
        if (!(Test-Path $root)) { break }
        Start-Sleep -Milliseconds 250
    }
    if (Test-Path $root) { Write-Output "Note: $root is still there" }
}
