# Always invoked by the uninstaller, including upgrades from older uninstall logs.
# Remove only the exact driver this application installed: its devices, its packages in the
# Windows driver store, and its settings.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'vdd-device.ps1')
if (!(Test-Path $marker)) {
    Write-Output 'Preserving preexisting Virtual Display Driver.'
    return
}
$registration = Get-Registration
if (!(Test-Owned $registration)) {
    Write-Output 'Preserving Virtual Display Driver changed outside EternalMonitor.'
    return
}
# Found first: the vendor's uninstaller deletes its folder. It removes the device, whichever
# package it runs on, and can delete one of the packages.
$vendorInf = if ($registration) { Join-Path $registration.InstallLocation 'MttVDD.inf' }
$packages = @(Find-Package $vendorInf, $bundledInf)
if ($registration) {
    $uninstaller = Join-Path $registration.InstallLocation 'unins000.exe'
    if (!(Test-Path $uninstaller)) { throw 'The owned Virtual Display Driver uninstaller is missing.' }
    $process = Start-Process -PassThru -Wait -FilePath $uninstaller -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
    if ($process.ExitCode -notin @(0, 3010)) { throw "Virtual Display Driver uninstall failed with exit $($process.ExitCode)." }
} else {
    Remove-Settings
}
foreach ($device in Get-VddDevices) {
    if ((Test-Driverless $device) -or $packages -contains (Get-Inf $device)) { Remove-Device $device.InstanceId }
}
# Without /uninstall Windows keeps a package that a device still uses. One that stays must not
# keep the next.
foreach ($package in $packages | Where-Object { Test-Path (Join-Path $env:windir "INF\$_") }) {
    try { Invoke-PnpUtil @('/delete-driver', $package) } catch { Write-Output "$package stays: $($_.Exception.Message)" }
}
