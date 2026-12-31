# Always invoked by the uninstaller, including upgrades from older uninstall logs.
# Removes what EternalMonitor's Setup added and nothing else: by its record (Read-Record in
# vdd-device.ps1), and for an install up to 0.3.8 also what the vendor's setup added for it. What
# Windows doesn't remove stays recorded, so the next Setup knows it for its own.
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
    # The vendor's setup ran since: the settings and VDDPATH are for its install now.
    if ($registration) { $record.Settings = $false; $record.VddPath = '' }
    Remove-Packages
    Restore-Settings
    if (Test-Path $marker) { Remove-Item $marker }
    return
}
# From here on, a stop leaves an unfinished removal.
if (Test-Path $marker) { $record.Marker = [IO.File]::ReadAllText($marker) }
$record.Step = 'install'
$vendorInstall = $owned -and $registration
if ($vendorInstall) {
    # Up to 0.3.8 the vendor's setup added the device, its 25.05.03 package and the settings file.
    $vendor = Find-Package $formerHash
    $record.Devices = @(@($record.Devices) + @(Get-VddDevices | Where-Object { $vendor -contains (Get-Inf $_) } | ForEach-Object { $_.InstanceId }) | Select-Object -Unique)
    $record.Packages = @($record.Packages | Where-Object { $_ -ne $formerHash }) + $formerHash
    $record.Settings = $true
}
Save-Record
if ($vendorInstall) { Remove-Vendor $registration }
Undo-Install
