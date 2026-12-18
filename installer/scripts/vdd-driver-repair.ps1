# Leaves one working Virtual Display Driver device when EternalMonitor installed the driver.
# Setup keeps an existing driver instead of running the vendor setup again, so a device removed in
# Device Manager, or left without its driver or with a driver error, stayed broken through every
# reinstall. Run elevated by the installer, before the scheduled tasks disable the device again.
#
# Extra devices are removed too (#302). A device whose driver package was deleted from the driver
# store loses its Display class, and neither the vendor's remove step nor our uninstall finds it.
# The next vendor setup adds a second device and binds the package to both: each makes a monitor,
# and Windows clones the two. So devices are matched by hardware id in every class, present or not.
#
# The rules, like the vendor's install.bat, which removes every Display device with this hardware
# id on each install, and with no state of their own:
#   - A device with no driver bound (no Display class, or no driver package from the store) shows
#     nothing for anyone. -RemoveDriverless removes all of them, whoever added them; Setup runs it
#     before the vendor setup, so its package binds only the device it adds.
#   - When EternalMonitor installed the driver and a device works (bound and off or running), the
#     device that stays is a running one if any, else the lowest instance id. Devices without a
#     driver, with a driver error, or no longer present are removed. Working devices that are off
#     (code 22) and bound to this install's own package are removed too, but only while none
#     runs: the app turns its devices off when it quits, so a device running during Setup
#     belongs to someone else. A running device is never removed. Working devices that stay
#     beside it are a conflict, reported with exit 12, which Setup logs and ignores.
#   - When none works, the package is staged and bound in place, or a device is added to replace
#     the broken ones, which are removed once it works.
#   - A driver another app installed is never changed.
# Windows has pnputil /remove-device from build 19041; before it nothing is removed (exit 12, or 1
# where a broken device would have to be replaced). A removal counts only once Windows no longer
# lists the device, and one that fails is retried by the next run, which finds it again.
#
# With -KeptPath, the instance id of the device that stays is written there for the check that
# follows (vdd-driver-verify.ps1). A rerun after success does nothing.
#
# Exit codes, which Setup turns into its messages (installer/EternalMonitor.iss):
#   0 working or repaired   1 repair failed   10 another app installed the driver   11 files missing
#   12 working, extra devices kept   13 Windows bound the package to no device
param([switch]$RemoveDriverless, [string]$KeptPath)
$ErrorActionPreference = 'Stop'
$hardwareId = 'Root\MttVDD'
$classGuid = '4D36E968-E325-11CE-BFC1-08002BE10318'
$firstRemoveBuild = 19041

# Every class, present or not. A query that fails stops the run: it is not an absent device.
function Get-VddDevices {
    @(Get-PnpDevice | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}

# One device by instance id, whatever its hardware ids now say. A query that fails stops the run.
function Get-Device([string]$Id) { @(Get-PnpDevice | Where-Object { $_.InstanceId -eq $Id })[0] }

function Get-Inf($device) { (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data }

function Test-Driverless($device) { $device.Class -ne 'Display' -or (Get-Inf $device) -notmatch '^oem[0-9]+\.inf$' }

# Bound to the package this install registered: Windows publishes an exact copy of the vendor's
# MttVDD.inf as %windir%\INF\oemN.inf. A package it cannot compare is not this one. An INF with
# the same bytes counts as this driver whatever catalog signed it: it is the same vendor driver.
function Test-OwnPackage($device) {
    try {
        $inf = Get-Inf $device
        ($inf -match '^oem[0-9]+\.inf$') -and
            (Get-FileHash (Join-Path $env:windir "INF\$inf")).Hash -eq (Get-FileHash (Join-Path $registration.InstallLocation 'MttVDD.inf')).Hash
    } catch { $false }
}

# Present, bound to an installed driver package, and either off (code 22, between streams) or running.
function Test-Healthy($device) {
    $device.Present -and [int]$device.Problem -in @(0, 22) -and !(Test-Driverless $device)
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
    if (Get-Device $Id) {
        throw "Windows did not remove the Virtual Display Driver device $Id."
    }
    Write-Output "Removed the Virtual Display Driver device $Id."
}

function Test-CanRemove { [int](Get-CimInstance -ClassName Win32_OperatingSystem).BuildNumber -ge $firstRemoveBuild }
$cannotRemove = "This Windows build cannot remove a device: pnputil /remove-device needs build $firstRemoveBuild."

function Save-Kept([string]$Id) { if ($KeptPath) { [IO.File]::WriteAllText($KeptPath, $Id) } }

# Windows took the package and bound it to no device, as when its publisher prompt is not
# approved, such as in session 0.
function Exit-Unbound {
    [Console]::Error.WriteLine('Windows did not bind the Virtual Display Driver package to any device.')
    exit 13
}

# A running device stays if there is one, else the lowest instance id.
function Get-Survivor { (Get-Working | Sort-Object { [int]$_.Problem -ne 0 }, InstanceId)[0].InstanceId }

# Removes the devices the rules allow beside the one that stays, which works, and exits. Devices
# start and stop meanwhile, so each one, and whether any device runs, is read again just before
# it goes, and the device that stays is chosen again from what is left.
function Complete-Repair([string]$Done) {
    $canRemove = Test-CanRemove
    $keep = Get-Survivor
    $failed = @()
    foreach ($id in @(Get-VddDevices | Where-Object { $_.InstanceId -ne $keep } | ForEach-Object { $_.InstanceId })) {
        $device = Get-Device $id
        if (!$device) { continue }
        # A working device goes only when it is off, bound to this install's package, and no
        # device runs.
        $healthy = Test-Healthy $device
        if ($healthy -and ([int]$device.Problem -ne 22 -or !(Test-OwnPackage $device))) { continue }
        if (!$canRemove) { $failed += $cannotRemove; break }
        # The package check reads files, and devices start meanwhile. So whether a device runs,
        # and then this device, are read once more, last, with nothing slow before the removal.
        # A device whose state changed stays for the next run to decide. Windows has no removal
        # that holds only while a device is off, so one that starts after this last read can
        # still go.
        $running = @(Get-Working | Where-Object { [int]$_.Problem -eq 0 }).Count -gt 0
        $device = Get-Device $id
        if (!$device) { continue }
        $now = Test-Healthy $device
        if ($now -ne $healthy -or ($now -and ($running -or [int]$device.Problem -ne 22))) { continue }
        try { Remove-Device $id } catch { $failed += $_.Exception.Message }
    }
    $keep = Get-Survivor
    if (!$keep) { throw "No working Virtual Display Driver device is left. $failed" }
    Save-Kept $keep
    if ($failed -and $canRemove) { throw ($failed -join ' ') }
    if ($failed) { Write-Output $cannotRemove }
    Write-Output "$Done $keep"
    $kept = @(Get-VddDevices | Where-Object { $_.InstanceId -ne $keep } | ForEach-Object { $_.InstanceId })
    if ($kept) {
        Write-Output "Conflict: kept the other Virtual Display Driver devices $($kept -join ', '). A device runs, one is bound to another driver package, or Windows cannot remove them."
        exit 12
    }
    exit 0
}

try {
    if ($KeptPath -and (Test-Path $KeptPath)) { Remove-Item $KeptPath }
    if ($RemoveDriverless) {
        $driverless = @(Get-VddDevices | Where-Object { Test-Driverless $_ } | ForEach-Object { $_.InstanceId })
        if (!$driverless) { Write-Output 'No Virtual Display Driver device without a driver.'; exit 0 }
        if (!(Test-CanRemove)) { Write-Output $cannotRemove; exit 12 }
        $failed = @()
        foreach ($id in $driverless) {
            # Bound since it was listed: it stays.
            $device = Get-Device $id
            if (!$device -or !(Test-Driverless $device)) { continue }
            try { Remove-Device $id } catch { $failed += $_.Exception.Message }
        }
        if ($failed) { throw ($failed -join ' ') }
        exit 0
    }

    $devices = @(Get-VddDevices)
    $working = @($devices | Where-Object { Test-Healthy $_ })
    if ($working.Count -eq 1 -and $devices.Count -eq 1) {
        Save-Kept $working[0].InstanceId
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
            Save-Kept (Get-Survivor)
            Write-Output 'Another app installed the Virtual Display Driver. EternalMonitor leaves its devices alone.'
            exit 0
        }
        [Console]::Error.WriteLine('Another app installed the Virtual Display Driver. EternalMonitor leaves it alone.')
        exit 10
    }

    if ($working.Count -gt 0) { Complete-Repair 'Kept the Virtual Display Driver device' }

    $inf = Join-Path $registration.InstallLocation 'MttVDD.inf'
    $nefcon = Join-Path $registration.InstallLocation 'nefconw.exe'
    if (!(Test-Path $inf) -or !(Test-Path $nefcon)) {
        [Console]::Error.WriteLine("The Virtual Display Driver files are missing from $($registration.InstallLocation).")
        exit 11
    }

    # Stage the package and bind it to matching devices. This alone repairs a device whose
    # driver package was deleted, and nothing is removed if it fails.
    Invoke-PnpUtil @('/add-driver', $inf, '/install')
    if (@(Get-Working).Count -gt 0) { Complete-Repair 'Repaired the Virtual Display Driver by reinstalling its driver package:' }

    # Still nothing works: add a device as the vendor install does, and bind it. A device that
    # does not start must be removed again, and so must the broken ones once it works.
    if (!(Test-CanRemove)) {
        if (!@(Get-VddDevices | Where-Object { $_.Present -and !(Test-Driverless $_) })) { Exit-Unbound }
        throw "$cannotRemove Setup does not replace the broken Virtual Display Driver device."
    }
    $broken = @(Get-VddDevices | ForEach-Object { $_.InstanceId })
    $process = Start-Process -FilePath $nefcon -WindowStyle Hidden -Wait -PassThru `
        -ArgumentList "--create-device-node --hardware-id $hardwareId --class-name Display --class-guid $classGuid"
    $added = @(Get-VddDevices | Where-Object { $broken -notcontains $_.InstanceId })
    if ($process.ExitCode -ne 0 -or $added.Count -ne 1) {
        foreach ($device in $added) { Remove-Device $device.InstanceId | Out-Null }
        throw "Could not add a Virtual Display Driver device: nefconw exited $($process.ExitCode)."
    }
    $new = $added[0].InstanceId
    # A failure here is judged by the device's state below, which undoes the new device.
    try { Invoke-PnpUtil @('/add-driver', $inf, '/install') } catch {}
    if (@(Get-Working | Where-Object { $_.InstanceId -eq $new }).Count -eq 0) {
        $unbound = Test-Driverless (Get-Device $new)
        Remove-Device $new | Out-Null
        if ($unbound) { Exit-Unbound }
        throw 'Windows did not start the new Virtual Display Driver device.'
    }
    # The new device works: only now remove the broken ones.
    Complete-Repair 'Repaired the Virtual Display Driver device:'
} catch {
    [Console]::Error.WriteLine("Virtual Display Driver repair failed: $($_.Exception.Message)")
    exit 1
}
