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
$name = 'UpdateTest' + [guid]::NewGuid().ToString('N')
$folder = New-Item -ItemType Directory -Path "$env:ProgramFiles\$name"
$exe = "$folder\Holder.exe"
$service = $null
try {
    Add-Type -OutputAssembly $exe -OutputType ConsoleApplication -ReferencedAssemblies System.ServiceProcess -TypeDefinition @'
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
        var share = args[2] == "Shared" ? FileShare.ReadWrite | FileShare.Delete : FileShare.Read;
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
    $command = '"{0}" {1} {2} "{3}"' -f $exe, $name, $Mode, $file
    $local = [pscredential]::new('NT AUTHORITY\LocalService', [securestring]::new())
    New-Service -Name $name -BinaryPathName $command -StartupType Manual -Credential $local | Out-Null
    $service = [System.ServiceProcess.ServiceController]::new($name)
    $service.Start()
    $service.WaitForStatus('Running', [TimeSpan]::FromSeconds(10))
    & $Run
    $service.Refresh()
    if (!$AllowExit -and $Mode -ne 'Brief' -and $service.Status -ne 'Running') {
        throw "The test service ended during the update ($($service.Status))"
    }
} finally {
    if ($service) {
        [IO.File]::WriteAllText("$exe.done", '')
        try {
            $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(10))
        } finally {
            $service.Dispose()
            sc.exe delete $name | Out-Null
            if ($LASTEXITCODE) { throw "Could not remove $name" }
        }
    }
    Remove-Item -LiteralPath "$exe.done",$exe -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $folder.FullName
}
