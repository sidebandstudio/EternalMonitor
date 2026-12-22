# Always invoked by the uninstaller, including upgrades from older uninstall logs.
# Removes what EternalMonitor's Setup added and nothing else: by its record (Read-Record in
# vdd-device.ps1), and for an install up to 0.3.8 with the vendor's own uninstaller. What Windows
# doesn't remove stays recorded, so the next Setup knows it for its own.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'vdd-device.ps1')
$record = Read-Record
$record.Refused = ''; $record.Boot = 0
$registration = Get-Registration
$owned = Test-Owned $registration
if (!$owned -and !$record.Step) {
    Write-Output 'Preserving a Virtual Display Driver EternalMonitor did not install, or that changed since.'
    # Another app's setup may have taken over from ours. The device is its own now, and Windows keeps
    # a package it uses.
    $record.Devices = @()
    Remove-Packages
    Restore-Settings
    if (Test-Path $marker) { Remove-Item $marker }
    return
}
# From here on, a stop leaves an unfinished removal.
if (Test-Path $marker) { $record.Marker = [IO.File]::ReadAllText($marker) }
$record.Step = 'install'; Save-Record
if ($owned -and $registration) {
    $uninstaller = Join-Path $registration.InstallLocation 'unins000.exe'
    if (!(Test-Path $uninstaller)) { throw 'The owned Virtual Display Driver uninstaller is missing.' }
    $process = Start-Process -PassThru -Wait -FilePath $uninstaller -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
    if ($process.ExitCode -notin @(0, 3010)) { throw "Virtual Display Driver uninstall failed with exit $($process.ExitCode)." }
}
Undo-Install
