#Requires -RunAsAdministrator
# On a disposable Windows installation with EternalMonitor installed:
#   .\Test-SetupInUse.ps1 C:\build\EternalMonitor-Setup.exe
#   .\Test-SetupInUse.ps1 C:\build\EternalMonitor-Setup.exe -Window
# In the window press Update or Repair. Expect the restart advice and Close.
# If an older Setup asks which action to take, choose Cancel installation.
param([Parameter(Mandatory)][string]$Setup, [switch]$Window)
$ErrorActionPreference = 'Stop'
$program = (Get-Item -LiteralPath $Setup).FullName
$app = "$env:ProgramFiles\EternalMonitor"
if (Get-Process -Name EternalMonitor-host -ErrorAction SilentlyContinue) {
    throw 'Quit EternalMonitor first.'
}
function InstalledFiles {
    Get-ChildItem -LiteralPath $app -File -Recurse | Sort-Object FullName |
        Get-FileHash | ForEach-Object { "$($_.Path) $($_.Hash)" }
}
$before = InstalledFiles
$log = Join-Path $env:TEMP ("Setup-{0}.log" -f [guid]::NewGuid())
Write-Host "Setup log at $log"
$options = '/SP- /NORESTART /LOG="{0}"' -f $log
if (!$Window) {
    # Earlier versions of the update helper supply these switches.
    $options += ' /SILENT /SUPPRESSMSGBOXES /CLOSEAPPLICATIONS /NORESTARTAPPLICATIONS'
}
& "$PSScriptRoot\With-FileHolder.ps1" -Mode Locked -Run {
    $process = Start-Process -FilePath $program -ArgumentList $options -PassThru
    $null = $process.Handle
    $process.WaitForExit()
    if (!$Window -and $process.ExitCode -ne 7) { throw "Setup returned $($process.ExitCode)" }
}
if (!(Select-String -LiteralPath $log -SimpleMatch 'EM file busy: avcodec-61.dll 32 service' -Quiet)) {
    throw 'Setup did not identify the file and its holder before copying.'
}
if (Select-String -LiteralPath $log -SimpleMatch 'Some applications could not be shut down.', 'Dest filename:' -Quiet) {
    throw 'Setup reached the shutdown question or started replacing files.'
}
if (Compare-Object $before (InstalledFiles)) { throw 'The installed files changed.' }
Write-Host 'PASS The lock stopped Setup before it changed any file.'
