# Leaves one working Virtual Display Driver device when EternalMonitor installed the driver, and
# installs the driver on a PC that has none. Run elevated by the installer, before the scheduled
# tasks disable the device. With -Update, run after that, it moves the device to the driver package
# this Setup ships.
#
# A device removed in Device Manager, or left without its driver or with a driver error, is
# replaced, and extra devices are removed (#302). A device whose driver package was deleted from
# the driver store loses its Display class. A package added later binds to every device with this
# hardware id: each makes a monitor, and Windows clones them. So devices are matched by hardware id
# in every class, present or not.
#
# The rules, with no state of their own:
#   - A PC has no driver when nothing is registered and no device has one bound. Setup installs the
#     package it ships there and records it. Devices without a driver (no Display class, or no driver
#     package from the store) show nothing for anyone and go first, so it binds only the device it
#     adds. If that fails, everything it added goes again.
#   - When EternalMonitor installed the driver and a device works (bound and off or running), the
#     device that stays is a running one if any, else the lowest instance id. Devices without a
#     driver, with a driver error, or no longer present are removed. Working devices that are off
#     (code 22) and bound to one of this install's own packages are removed too, but only while none
#     runs: the app turns its devices off when it quits, so a device running during Setup
#     belongs to someone else. A running device is never removed. Working devices that stay
#     beside it are a conflict, reported with exit 12, which Setup logs and ignores.
#   - When none works, the package is staged and bound in place, or a device is added to replace
#     the broken ones, which are removed once it works.
#   - A driver another app installed is never changed.
# A removal that fails is retried by the next run, which finds the device again.
#
# Windows asks the user to approve a package's publisher each time a package it doesn't have yet is
# added, unless they ticked "Always trust software from". So one Setup run adds at most one: a repair
# uses the vendor's package when Windows still has it, else the one Setup ships.
#
# -Update changes the driver only when the PC has one device, off, bound to the vendor's package this
# install registered. The device is started once on the new package and turned off again. When Windows
# doesn't take the package, bind it or start the device, the new package is deleted, which puts
# the device back on the vendor's, and Setup goes on with that driver.
#
# With -KeptPath, the instance id of the device that stays is written there for the check that
# follows (vdd-driver-verify.ps1). A rerun after success does nothing.
#
# Exit codes, which Setup turns into its messages (installer/EternalMonitor.iss):
#   0 working, installed, repaired, updated, or put back after a failed update   1 failed
#   10 another app installed the driver   12 working, extra devices kept
#   13 Windows did not take the package, or bound it to no device
param([switch]$Update, [string]$KeptPath)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'vdd-device.ps1')
# What Windows returns when its publisher prompt was refused, or could not be shown.
$publisherErrors = 0xE0000242, 0xE0000243, 1223

# Bound to one of this install's packages: the vendor's, or the one Setup ships. One it cannot
# compare is not this install's.
function Test-OwnPackage($device) {
    try { (Find-Package $vendorInf, $bundledInf) -contains (Get-Inf $device) } catch { $false }
}

# Present, bound to an installed driver package, and either off (code 22, between streams) or running.
function Test-Healthy($device) {
    $device.Present -and [int]$device.Problem -in @(0, 22) -and !(Test-Driverless $device)
}

function Get-Working { @(Get-VddDevices | Where-Object { Test-Healthy $_ }) }

function Save-Kept([string]$Id) { if ($KeptPath) { [IO.File]::WriteAllText($KeptPath, $Id) } }

# Deletes the package Setup ships. Windows moves devices using it to the next matching package it
# has, or to none.
function Remove-BundledPackage {
    foreach ($package in Find-Package $bundledInf) { Invoke-PnpUtil @('/delete-driver', $package, '/uninstall') }
}

# A failed install on a PC that had no driver leaves nothing behind.
function Undo-Install {
    if (!$fresh) { return }
    try { Remove-BundledPackage } catch { Write-Output "The driver package stays: $($_.Exception.Message)" }
    if ($addedSettings) { Remove-Settings }
    Remove-Item $marker
}

# Windows did not take the package, or bound it to no device, as when its publisher prompt is not
# approved, such as in session 0.
function Exit-Unbound([string]$Message = 'Windows did not bind the Virtual Display Driver package to any device.') {
    Undo-Install
    [Console]::Error.WriteLine($Message)
    exit 13
}

# Whether the device runs on its driver. A driver that crashes is started again a few times before
# Windows gives up, so the state counts a moment after the start. The device is off afterwards.
function Test-Starts([string]$Id) {
    try {
        Enable-PnpDevice -InstanceId $Id -Confirm:$false
        Start-Sleep -Seconds 3
        $device = Get-Device $Id
        [int]$device.Problem -eq 0 -and $device.Status -eq 'OK'
    } finally { Disable-PnpDevice -InstanceId $Id -Confirm:$false }
}

# A running device stays if there is one, else the lowest instance id.
function Get-Survivor { (Get-Working | Sort-Object { [int]$_.Problem -ne 0 }, InstanceId)[0].InstanceId }

# Removes the devices the rules allow beside the one that stays, which works, and exits. Devices
# start and stop meanwhile, so each one, and whether any device runs, is read again just before
# it goes, and the device that stays is chosen again from what is left.
function Complete-Repair([string]$Done) {
    $script:fresh = $false # A device works: a failure from here on undoes nothing.
    $keep = Get-Survivor
    $failed = @()
    foreach ($id in @(Get-VddDevices | Where-Object { $_.InstanceId -ne $keep } | ForEach-Object { $_.InstanceId })) {
        $device = Get-Device $id
        if (!$device) { continue }
        # A working device goes only when it is off, bound to one of this install's packages, and
        # no device runs.
        $healthy = Test-Healthy $device
        if ($healthy -and ([int]$device.Problem -ne 22 -or !(Test-OwnPackage $device))) { continue }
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
    if ($failed) { throw ($failed -join ' ') }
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
    $fresh = $false
    $devices = @(Get-VddDevices)
    $working = @($devices | Where-Object { Test-Healthy $_ })
    if (!$Update -and $working.Count -eq 1 -and $devices.Count -eq 1) {
        Save-Kept $working[0].InstanceId
        Write-Output 'Virtual Display Driver device is installed.'
        exit 0
    }

    $registration = Get-Registration
    $vendorInf = if ($registration) { Join-Path $registration.InstallLocation 'MttVDD.inf' }
    $owned = Test-Owned $registration
    if ($Update) {
        $from = if ($devices.Count -eq 1 -and $working.Count -eq 1) { Get-Inf $working[0] }
        if ($owned -and (Find-Package $bundledInf) -contains $from) {
            Write-Output 'The Virtual Display Driver is the one this Setup ships.'
            exit 0
        }
        if (!$owned -or (Find-Package $vendorInf) -notcontains $from -or [int]$working[0].Problem -ne 22) {
            Write-Output "Not updating the Virtual Display Driver: installed by EternalMonitor $owned, devices $($devices.Count), working $($working.Count), package '$from', state $($working.Problem -join ' ')."
            exit 0
        }
        $id = $working[0].InstanceId
        try {
            Invoke-PnpUtil @('/add-driver', $bundledInf, '/install')
            if ((Find-Package $bundledInf) -notcontains (Get-Inf (Get-Device $id))) { throw 'Windows did not bind the new driver package.' }
            if (!(Test-Starts $id)) { throw 'The device did not start on the new driver package.' }
            Write-Output "Updated the Virtual Display Driver of $id."
        } catch {
            Write-Output "Virtual Display Driver update failed, putting the previous driver back: $($_.Exception.Message)"
            try { Remove-BundledPackage } catch { Write-Output $_.Exception.Message }
            # Windows has the vendor's package already, so this asks nothing.
            if ((Find-Package $vendorInf) -notcontains (Get-Inf (Get-Device $id))) { Invoke-PnpUtil @('/add-driver', $vendorInf, '/install') }
            $device = Get-Device $id
            if (!(Test-Healthy $device) -or (Find-Package $vendorInf) -notcontains (Get-Inf $device)) { throw 'The previous driver could not be put back.' }
            Write-Output "The Virtual Display Driver of $id is the previous one again."
        }
        exit 0
    }

    # No driver on this PC: nothing is registered, and no device has one.
    $fresh = !$owned -and !$registration -and !@($devices | Where-Object { !(Test-Driverless $_) })
    if (!$owned -and !$fresh) {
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

    if ($fresh) {
        [IO.File]::WriteAllText($marker, $ownInstall)
        # Binding this one too would make a second monitor, but it is no reason to stop.
        foreach ($device in $devices) { try { Remove-Device $device.InstanceId } catch { Write-Output $_.Exception.Message } }
        $addedSettings = Add-Settings
    }

    # Stage the package and bind it to matching devices. This alone repairs a device whose
    # driver package was deleted, and nothing is removed if it fails.
    $inf = if (Find-Package $vendorInf) { $vendorInf } else { $bundledInf }
    try { Invoke-PnpUtil @('/add-driver', $inf, '/install') } catch {
        if ($LASTEXITCODE -in $publisherErrors) { Exit-Unbound $_.Exception.Message }
        throw
    }
    if (@(Get-Working).Count -gt 0) { Complete-Repair 'Repaired the Virtual Display Driver by reinstalling its driver package:' }

    # Still nothing works: add a device as the vendor install does, and bind it. A device that
    # does not start must be removed again, and so must the broken ones once it works.
    $new = Add-RootDevice
    # A failure here is judged by the device's state below, which undoes the new device.
    try { Invoke-PnpUtil @('/add-driver', $inf, '/install') } catch {}
    if (@(Get-Working | Where-Object { $_.InstanceId -eq $new }).Count -eq 0) {
        $unbound = Test-Driverless (Get-Device $new)
        Remove-Device $new | Out-Null
        if ($unbound) { Exit-Unbound }
        throw 'Windows did not start the new Virtual Display Driver device.'
    }
    # The new device works: only now remove the broken ones.
    Complete-Repair "$(if ($fresh) { 'Installed' } else { 'Repaired' }) the Virtual Display Driver device:"
} catch {
    [Console]::Error.WriteLine("Virtual Display Driver repair failed: $($_.Exception.Message)")
    Undo-Install
    exit 1
}
