# Records the Virtual Display Driver devices that are EternalMonitor's when Setup runs the vendor
# setup, in ..\driver\eternalmonitor-devices.txt. The repair step removes an extra device that
# works only when this record or its other rules show the device is EternalMonitor's
# (vdd-driver-repair.ps1).
#
# Setup saves the devices before the vendor setup (-Action save) and records them after it
# (-Action record). The devices the vendor setup added are recorded, and so are the ones that did
# not work before it: a device whose driver package was deleted works again only because the
# vendor setup bound the package to it. A device that worked before is left out. Without a saved
# list nothing is recorded, and the repair step treats the install as one from before the record.
# Run elevated by the installer. Exit codes: 0 done, 1 failed, which Setup logs and ignores.
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('save', 'record')]
    [string]$Action,
    [Parameter(Mandatory = $true)]
    [string]$Path
)
$ErrorActionPreference = 'Stop'
$hardwareId = 'Root\MttVDD'
$recordPath = Join-Path $PSScriptRoot '..\driver\eternalmonitor-devices.txt'

# The rules of vdd-driver-repair.ps1: every class, and working means bound and off or running.
function Get-VddDevices {
    @(Get-PnpDevice -PresentOnly | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}
function Test-Healthy($device) {
    $inf = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data
    ($inf -match '^oem[0-9]+\.inf$') -and ([int]$device.Problem -in @(0, 22))
}

try {
    if ($Action -eq 'save') {
        $lines = @(Get-VddDevices | ForEach-Object { "$(if (Test-Healthy $_) { 'working' } else { 'broken' }) $($_.InstanceId)" })
        [IO.File]::WriteAllLines($Path, [string[]]$lines)
        Write-Output "Saved $($lines.Count) Virtual Display Driver devices before the vendor setup."
        exit 0
    }
    $working = @([IO.File]::ReadAllLines($Path) | Where-Object { $_ -match '^working ' } | ForEach-Object { $_.Substring(8) })
    $ours = @(Get-VddDevices | Where-Object { $working -notcontains $_.InstanceId } | ForEach-Object { $_.InstanceId })
    [IO.File]::WriteAllLines($recordPath, [string[]]$ours)
    Write-Output "Recorded EternalMonitor's Virtual Display Driver devices: $($ours -join ', ')"
    exit 0
} catch {
    [Console]::Error.WriteLine("Could not record the Virtual Display Driver devices: $($_.Exception.Message)")
    exit 1
}
