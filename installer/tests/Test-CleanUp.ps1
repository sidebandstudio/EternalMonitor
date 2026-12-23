# Runs installer/scripts/clean-up.ps1 with a stand-in for the app: it must be started once, as the
# person at this screen, without administrator rights, and its answer must come back. No task may
# stay behind. Needs administrator rights; without anyone signed in, the script has to say so.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '..\scripts\clean-up.ps1'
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
function Run([string]$Answer, [string[]]$More) {
    [IO.File]::WriteAllText("$root\answer.txt", $Answer)
    [IO.File]::WriteAllText("$root\ran.txt", '')
    $said = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script -App $app -TaskName $task @More
    if (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue) { throw 'The task is still there' }
    [pscustomobject]@{Code = $LASTEXITCODE; Said = $said -join ' '; Ran = @([IO.File]::ReadAllLines("$root\ran.txt")) }
}
try {
    & icacls.exe $root /grant '*S-1-5-32-545:(OI)(CI)M' /Q | Out-Null
    $session = (Get-Process -Id $PID).SessionId
    if (!(Get-Process explorer -ErrorAction SilentlyContinue | Where-Object SessionId -eq $session)) {
        $result = Run '0'
        if ($result.Code -ne 2 -or $result.Ran.Count) { throw "Nobody is signed in, but: $result" }
        Write-Output 'PASS: nobody is signed in here, and the script said so. The rest needs a desktop.'
        return
    }
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $filtered = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA -eq 1
    foreach ($case in @(
        @{Answer = '0'; More = @(); Args = '--clean-up'; Code = 0},
        @{Answer = '1'; More = @(); Args = '--clean-up'; Code = 1},
        @{Answer = '2'; More = @('-Settings'); Args = '--clean-up|settings'; Code = 2},
        @{Answer = '-1073741819'; More = @('-Settings'); Args = '--clean-up|settings'; Code = 2},
        @{Answer = 'hang'; More = @(); Args = '--clean-up'; Code = 2})) {
        $result = Run $case.Answer $case.More
        $parts = "$($result.Ran)" -split ';'
        if ($result.Code -ne $case.Code -or $result.Ran.Count -ne 1 -or $parts[0] -ne $case.Args -or $parts[1] -ne $me) {
            throw "Answer $($case.Answer): $($result | Format-List | Out-String)"
        }
        if ($filtered -and $parts[2] -ne 'False') { throw 'The app ran as administrator' }
    }
    if (Get-Process app -ErrorAction SilentlyContinue | Where-Object Path -eq $app) { throw 'The app that hung still runs' }
    Write-Output "PASS: started once as the person here$(if (!$filtered) { ' (UAC is off on this PC)' }), and its answer came back"
} finally { Remove-Item $root -Recurse -Force }
