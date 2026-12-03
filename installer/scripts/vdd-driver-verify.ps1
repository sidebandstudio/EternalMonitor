# A vendor setup exit code and uninstall registration do not prove that Windows
# accepted the driver. Publisher approval can fail in session 0 while the vendor
# installer returns success and leaves an unbound devnode.
#
# One device that Windows bound and that is off or running is enough: that is the device the
# repair step keeps, and extra devices are its job (vdd-driver-repair.ps1). A broken device
# beside a new one, such as one whose driver package was deleted, must not fail Setup before
# the repair step can remove it.
$ErrorActionPreference = 'Stop'
$devices = @(Get-PnpDevice -Class Display -PresentOnly | Where-Object {
    $ids = (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds').Data
    $ids -contains 'Root\MttVDD'
})
if ($devices.Count -eq 0) { throw 'The Virtual Display Driver device is absent.' }
$failure = $null
foreach ($device in $devices) {
    $inf = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data
    $version = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverVersion').Data
    if ($inf -notmatch '^oem[0-9]+\.inf$' -or !$version) {
        if (!$failure) { $failure = 'Windows has not bound the Virtual Display Driver. Run setup in an interactive Windows session and approve its publisher prompt.' }
    } elseif ([int]$device.Problem -notin @(0,22)) {
        # The on-demand display normally remains disabled until an iPad connects.
        if (!$failure) { $failure = "Virtual Display Driver reports device problem $($device.Problem)." }
    } else {
        Write-Output "Virtual Display Driver verified: $($device.InstanceId), $inf, $version"
        exit 0
    }
}
throw $failure
