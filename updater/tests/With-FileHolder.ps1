#Requires -RunAsAdministrator
# Run on a disposable Windows test installation only. For example:
# .\With-FileHolder.ps1 Shared { Start-Process $setup -Wait -ArgumentList $flags }
# The service declines stop requests. It opens one installed DLL before it
# reports Running and exits on its own, even if the test runner goes away.
param(
    [Parameter(Mandatory)][ValidateSet('Shared','Locked','Brief')][string]$Mode,
    [Parameter(Mandatory)][scriptblock]$Run,
    [switch]$AllowExit,
    [string]$File = "$env:ProgramFiles\EternalMonitor\avcodec-61.dll"
)
$ErrorActionPreference = 'Stop'
$file = (Get-Item -LiteralPath $File).FullName
$holderName = 'UpdateTest' + [guid]::NewGuid().ToString('N')
$holderFolder = New-Item -ItemType Directory -Path "$env:ProgramFiles\$holderName"
$holderExe = "$holderFolder\Holder.exe"
$holderService = $null
try {
    Add-Type -OutputAssembly $holderExe -OutputType ConsoleApplication -ReferencedAssemblies System.ServiceProcess -TypeDefinition @'
using System;
using System.IO;
using System.ServiceProcess;
using System.Threading;

class Holder : ServiceBase {
    static void Main(string[] args) {
        Run(new Holder { ServiceName = args[0], CanStop = false, AutoLog = false });
    }

    protected override void OnStart(string[] unused) {
        var args = Environment.GetCommandLineArgs();
        var share = args[2] == "Shared" ? FileShare.Read | FileShare.Delete : FileShare.Read;
        var file = File.Open(args[3], FileMode.Open, FileAccess.Read, share);
        ThreadPool.QueueUserWorkItem(delegate {
            using (file) {
                var limit = DateTime.UtcNow.AddSeconds(args[2] == "Brief" ? 3 : 240);
                while (DateTime.UtcNow < limit && !File.Exists(args[0] + ".done"))
                    Thread.Sleep(50);
            }
            Stop();
        });
    }
}
'@
    $holderCommand = '"{0}" {1} {2} "{3}"' -f $holderExe, $holderName, $Mode, $file
    $holderLocal = [pscredential]::new('NT AUTHORITY\LocalService', [securestring]::new())
    New-Service -Name $holderName -BinaryPathName $holderCommand -StartupType Manual -Credential $holderLocal | Out-Null
    $holderService = [System.ServiceProcess.ServiceController]::new($holderName)
    $holderService.Start()
    $holderService.WaitForStatus('Running', [TimeSpan]::FromSeconds(10))
    & $Run
    $holderService.Refresh()
    if (!$AllowExit -and $Mode -ne 'Brief' -and $holderService.Status -ne 'Running') {
        throw "The test service ended during the update ($($holderService.Status))"
    }
} finally {
    if ($holderService) {
        [IO.File]::WriteAllText("$holderExe.done", '')
        try {
            $holderService.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(10))
        } finally {
            $holderService.Dispose()
            sc.exe delete $holderName | Out-Null
            if ($LASTEXITCODE) { throw "Could not remove $holderName" }
        }
    }
    Remove-Item -LiteralPath "$holderExe.done",$holderExe -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $holderFolder.FullName
}
