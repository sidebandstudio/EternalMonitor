# Leaves one working Virtual Display Driver device when EternalMonitor installed the driver.
# Setup keeps an existing driver instead of running the vendor setup again, so a device removed in
# Device Manager, or left without its driver or with a driver error, stayed broken through every
# reinstall. Run elevated by the installer, before the scheduled tasks disable the device again.
#
# Extra devices are removed too. A device whose driver package was deleted from the driver store
# loses its Display class, and neither the vendor's remove step nor our uninstall finds it. The
# next vendor setup adds a second device, and the package binds to both: each makes a monitor, and
# Windows clones the two (#302). So devices are matched by hardware id in every class.
#
# The ownership marker proves only that EternalMonitor installed the driver package, and anyone
# can add a device for an installed package. So an extra device is removed only when it is:
#   - recorded as EternalMonitor's in ..\driver\eternalmonitor-devices.txt (vdd-driver-record.ps1
#     writes it when Setup runs the vendor setup, and this script keeps it current);
#   - broken: no driver bound, or a Windows problem code other than 22 (off). This includes a
#     device that was broken when this run started and works only because it staged the package;
#   - or off (code 22) on an install from before the record existed. The app turns its devices off
#     when it quits, so the extras earlier versions left are removed by the next update.
# A working device kept, with others that may not be removed, is a conflict: it is reported with
# exit 12, which Setup logs and ignores. The device that stays is a recorded one if any works, else
# the working one with the lowest instance id. Windows has pnputil /remove-device from build
# 19041. Before it nothing is removed, which is exit 12 too.
#
# It changes nothing while exactly one device exists and works, and nothing for a driver another
# app installed. The driver package is staged first, and a replacement device must work before the
# broken ones are removed, so a failure leaves a working device in place. A removal that fails is
# retried on the next run. A rerun after success does nothing.
#
# Exit codes, which Setup turns into its messages (installer/EternalMonitor.iss):
#   0 working or repaired   1 repair failed   10 another app installed the driver   11 files missing
#   12 working, extra devices kept
$ErrorActionPreference = 'Stop'
$hardwareId = 'Root\MttVDD'
$classGuid = '4D36E968-E325-11CE-BFC1-08002BE10318'
$recordPath = Join-Path $PSScriptRoot '..\driver\eternalmonitor-devices.txt'
$firstRemoveBuild = 19041

# Every class: a device without its driver reports no class.
function Get-VddDevices {
    @(Get-PnpDevice -PresentOnly | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}

# Bound to an installed driver package, and either off (code 22, between streams) or running.
function Test-Healthy($device) {
    $inf = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data
    ($inf -match '^oem[0-9]+\.inf$') -and ([int]$device.Problem -in @(0, 22))
}

function Get-Working { @(Get-VddDevices | Where-Object { Test-Healthy $_ }) }

function Invoke-PnpUtil([string[]]$Arguments) {
    pnputil.exe @Arguments | Out-Null
    # 3010: done, takes effect after a restart. 259: staged, no device needed updating.
    if ($LASTEXITCODE -notin @(0, 3010, 259)) {
        throw "pnputil $($Arguments[0]) exited $LASTEXITCODE."
    }
}

# pnputil can report success, 259 or a pending restart and leave the device in place, present
# or not, so a removal counts only once Windows no longer lists the device at all.
function Remove-Device([string]$Id) {
    Invoke-PnpUtil @('/remove-device', $Id)
    if (@(Get-PnpDevice -InstanceId $Id -ErrorAction SilentlyContinue).Count -gt 0) {
        throw "Windows did not remove the Virtual Display Driver device $Id."
    }
    $script:recorded = @($script:recorded | Where-Object { $_ -ne $Id })
    Save-Record
}

function Save-Record { [IO.File]::WriteAllLines($recordPath, [string[]]@($script:recorded | Sort-Object -Unique)) }

# Removes the extra devices beside $Keep, which works, that the rules above allow, and exits.
function Complete-Repair([string]$Keep, [string]$Done) {
    $extras = @(Get-VddDevices | Where-Object { $_.InstanceId -ne $Keep })
    $ours = @($extras | Where-Object {
        $recorded -contains $_.InstanceId -or $brokenAtStart -contains $_.InstanceId -or
            !(Test-Healthy $_) -or ($legacy -and [int]$_.Problem -eq 22)
    } | ForEach-Object { $_.InstanceId })
    $others = @($extras | Where-Object { $ours -notcontains $_.InstanceId } | ForEach-Object { $_.InstanceId })
    # Recorded first, so a removal that fails is retried as EternalMonitor's. An install from
    # before the record starts it with the device that stays.
    $script:recorded = @($recorded) + $ours + @(if ($legacy) { $Keep })
    Save-Record
    $failed = @()
    if ($canRemove) {
        foreach ($id in $ours) {
            try { Remove-Device $id; Write-Output "Removed the extra Virtual Display Driver device $id." }
            catch { $failed += $_.Exception.Message }
        }
        $ours = @()
    }
    if ($failed) { throw ($failed -join ' ') }
    Write-Output "$Done $Keep"
    if ($others) {
        Write-Output "Conflict: kept the Virtual Display Driver devices $($others -join ', '). They work, and nothing shows they are EternalMonitor's."
    }
    if ($ours) {
        Write-Output "Kept the extra Virtual Display Driver devices $($ours -join ', '): Windows build $build cannot remove a device (pnputil /remove-device needs $firstRemoveBuild)."
    }
    exit $(if ($others -or $ours) { 12 } else { 0 })
}

try {
    $devices = @(Get-VddDevices)
    $working = @($devices | Where-Object { Test-Healthy $_ })
    if ($working.Count -gt 0 -and $devices.Count -eq 1) {
        Write-Output 'Virtual Display Driver device is installed.'
        exit 0
    }

    # The ownership rule of vdd-driver-remove.ps1: Setup recorded this exact vendor install
    # when it ran the vendor setup itself.
    $marker = Join-Path $PSScriptRoot '..\driver\installed-by-eternalmonitor.txt'
    $registration = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1' -ErrorAction SilentlyContinue |
        Where-Object { $_.InstallLocation -and $_.DisplayVersion } | Select-Object -First 1
    $owned = $registration -and (Test-Path $marker) -and
        ([IO.File]::ReadAllText($marker) -eq ((Join-Path $registration.InstallLocation 'unins000.exe') + "`r`n" + $registration.DisplayVersion))
    if (!$owned) {
        # Another app's devices stay as they are, extra ones included.
        if ($working.Count -gt 0) {
            Write-Output 'Another app installed the Virtual Display Driver. EternalMonitor leaves its devices alone.'
            exit 0
        }
        [Console]::Error.WriteLine('Another app installed the Virtual Display Driver. EternalMonitor leaves it alone.')
        exit 10
    }

    $legacy = !(Test-Path $recordPath)
    $recorded = @(if (!$legacy) { [IO.File]::ReadAllLines($recordPath) | Where-Object { $_ } })
    $brokenAtStart = @($devices | Where-Object { $working.InstanceId -notcontains $_.InstanceId } | ForEach-Object { $_.InstanceId })
    $build = [int](Get-CimInstance -ClassName Win32_OperatingSystem).BuildNumber
    $canRemove = $build -ge $firstRemoveBuild
    # A recorded device stays if one works, else the lowest instance id.
    function Get-Survivor { (Get-Working | Sort-Object { $recorded -notcontains $_.InstanceId }, InstanceId)[0].InstanceId }

    if ($working.Count -gt 0) { Complete-Repair (Get-Survivor) 'Kept the Virtual Display Driver device' }

    $inf = Join-Path $registration.InstallLocation 'MttVDD.inf'
    $nefcon = Join-Path $registration.InstallLocation 'nefconw.exe'
    if (!(Test-Path $inf) -or !(Test-Path $nefcon)) {
        [Console]::Error.WriteLine("The Virtual Display Driver files are missing from $($registration.InstallLocation).")
        exit 11
    }

    # Stage the package and bind it to matching devices. This alone repairs a device whose
    # driver package was deleted, and nothing is removed if it fails.
    Invoke-PnpUtil @('/add-driver', $inf, '/install')
    if (@(Get-Working).Count -gt 0) { Complete-Repair (Get-Survivor) 'Repaired the Virtual Display Driver by reinstalling its driver package:' }

    # Still nothing works: add a device as the vendor install does, and bind it. A device that
    # does not start must be removed again, and so must the broken ones once it works.
    if (!$canRemove) {
        throw "Windows build $build cannot remove a device (pnputil /remove-device needs $firstRemoveBuild), so Setup does not replace the broken one."
    }
    $broken = @(Get-VddDevices | ForEach-Object { $_.InstanceId })
    $process = Start-Process -FilePath $nefcon -WindowStyle Hidden -Wait -PassThru `
        -ArgumentList "--create-device-node --hardware-id $hardwareId --class-name Display --class-guid $classGuid"
    $added = @(Get-VddDevices | Where-Object { $broken -notcontains $_.InstanceId })
    $recorded = @($recorded) + @($added | ForEach-Object { $_.InstanceId })
    Save-Record
    if ($process.ExitCode -ne 0 -or $added.Count -ne 1) {
        foreach ($device in $added) { Remove-Device $device.InstanceId }
        throw "Could not add a Virtual Display Driver device: nefconw exited $($process.ExitCode)."
    }
    $new = $added[0].InstanceId
    # A failure here is judged by the device's state below, which undoes the new device.
    try { Invoke-PnpUtil @('/add-driver', $inf, '/install') } catch {}
    if (@(Get-Working | Where-Object { $_.InstanceId -eq $new }).Count -eq 0) {
        Remove-Device $new
        throw 'Windows did not start the new Virtual Display Driver device.'
    }
    # The new device works: only now remove the broken ones, by instance.
    Complete-Repair $new 'Repaired the Virtual Display Driver device:'
} catch {
    [Console]::Error.WriteLine("Virtual Display Driver repair failed: $($_.Exception.Message)")
    exit 1
}
