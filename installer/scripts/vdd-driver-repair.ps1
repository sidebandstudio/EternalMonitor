# Leaves one working Virtual Display Driver device when EternalMonitor installed the driver, and
# installs the driver on a PC that has none. Run elevated by the installer, before the scheduled
# tasks disable the device. With -Update, run after that, it moves a device whose driver fails on this
# PC to the driver package this Setup ships. A driver that works stays as it is.
#
# A device removed in Device Manager, or left without its driver or with a driver error, is
# replaced, and extra devices are removed (#302): each makes a monitor, and Windows clones them. A
# device whose driver package was deleted from the driver store loses its Display class. So devices
# are matched by hardware id in every class, present or not.
#
# The rules:
#   - A PC has no driver when nothing is registered and no device has one bound. Setup adds the
#     package it ships and one device. Once Windows has the package, devices without a driver go,
#     whoever added them: they show nothing for anyone, and Windows could bind the package to them
#     later. A failure takes back everything Setup added.
#   - When EternalMonitor installed the driver and a device works (bound and off or running), the
#     device that stays is a running one if any, else the lowest instance id. Devices without a
#     driver, with a driver error, or no longer present are removed. Working devices that are off
#     (code 22) go too when they are this install's, but only while none runs: the app turns its
#     devices off when it quits, so a device running during Setup belongs to someone else. A
#     running device is never removed. Working devices that stay beside it are a conflict,
#     reported with exit 12, which Setup logs and ignores.
#   - When none works, a device without a driver gets one, or a device is added to replace the
#     broken ones, which are removed once it works.
#   - A driver another app installed is never changed.
#
# -Update changes the driver only when EternalMonitor installed it, the PC has one device, off, bound
# to the vendor's package, and the app noted that it fails here (Get-KeepReason). The device must
# start on the new package and show a monitor. Otherwise it goes back to the vendor's, which stays in
# the driver store.
#
# Setup's record (Read-Record in vdd-device.ps1) names each change before it is made. A run that was
# stopped, by a restart, a crash or the deadline in vdd-run.ps1, leaves its step there, and the next
# run finishes it or takes it back. -Undo takes it back at once.
#
# Windows asks the user to approve a package's publisher each time a package it doesn't have yet is
# added, unless they ticked "Always trust software from". So one Setup run adds at most one: a repair
# uses the vendor's package when Windows still has it, else the one Setup ships. A package that was
# refused, ran out of time or didn't start is not tried again with -Silent, as in-app updates run
# Setup. Running Setup by hand tries it again.
#
# Adding the package is a step of its own, -Package, which has the time to answer. The other steps end
# with 15 before they change anything when they need it first, and Setup runs them again after it.
#
# With -KeptPath, the instance id of the device that stays is written there for the check that
# follows (vdd-driver-verify.ps1). A rerun after success does nothing.
#
# Exit codes, which Setup turns into its messages (installer/EternalMonitor.iss):
#   0 working, installed, repaired or updated, or the earlier driver kept   1 failed
#   10 another app installed the driver   12 working, extra devices kept
#   13 Windows did not take the package, or bound it to no device
#   14 Windows finishes after a restart   15 -Package first, then this again
#   16 no driver: refused before, and not asked again
param([switch]$Update, [switch]$Package, [switch]$Undo, [switch]$Silent, [string]$KeptPath)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'vdd-device.ps1')

# This install's: bound to the vendor's 25.05.03 package, which every EternalMonitor up to 0.3.8
# installed, or a device Setup added. Other apps ship Setup's package too. One it cannot compare is not.
function Test-OwnPackage($device) {
    try { (Find-Package $formerHash) -contains (Get-Inf $device) -or (Test-Added $device) } catch { $false }
}

# Present, bound to an installed driver package, and either off (code 22, between streams) or running.
function Test-Healthy($device) {
    $device.Present -and [int]$device.Problem -in @(0, 22) -and !(Test-Driverless $device)
}

function Get-Working { @(Get-VddDevices | Where-Object { Test-Healthy $_ }) }

function Save-Kept([string]$Id) { if ($KeptPath) { [IO.File]::WriteAllText($KeptPath, $Id) } }

# Windows' count of boots, as the app reads it (boot_id in host/src/vdd_device.rs). 0: not known.
function Get-Boot {
    [int](Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters' -Name BootId -ErrorAction SilentlyContinue).BootId
}

# The published name of the package Setup ships. Ends the run when Windows doesn't have it yet.
function Get-BundledPackage {
    $name = @(Find-Package $bundled)[0]
    if ($name) { return $name }
    Write-Host 'Windows needs the driver package first.'
    exit 15
}

# Adds that package to the driver store. pnputil's exit code can name a restart or no matching device,
# so only the store decides.
function Add-BundledPackage {
    if (Find-Package $bundled) { return }
    $record.Packages = @($record.Packages | Where-Object { $_ -ne $bundled }) + $bundled; Save-Record
    if (!(Test-Trusted)) { Write-Host "Windows may ask about the driver's publisher now." } # Setup's page waits for this line.
    pnputil.exe /add-driver $bundledInf | Out-Null
    $code = $LASTEXITCODE
    if (Find-Package $bundled) { return }
    $record.Packages = @($record.Packages | Where-Object { $_ -ne $bundled }); Save-Record
    $script:refused = $true
    throw "Windows did not take the driver package: pnputil exited $code."
}

# Why a driver that EternalMonitor installed stays as it is, or nothing when the device may move to the
# package Setup ships. The app notes how often in a row the driver failed on this PC (NOTE_FILE in
# host/src/capture/second_screen/memory.rs). One slow start is not enough. The update turns the device
# on, and on some PCs with more than one graphics card that turns the built-in screen off until a
# restart. So nothing changes there, and nowhere that Windows can't tell.
function Get-KeepReason([string]$Version) {
    try {
        $note = Read-Json $noteFile
        if (!$note) { return 'no failure record' }
        # The bundled upgrade replaces only the vendor's 25.05.03 package. The host
        # identifies it by the registered version, not the INF's 23.40.36.27.
        # Another version can leave its note behind until the next failed start.
        if (!$Version -or $note.driver -isnot [string] -or $note.driver -cne $Version) {
            return 'the failures do not identify this driver'
        }
        # Match the types in memory.rs. A cast alone rounds 1.7 failures up to two.
        if (($note.format -isnot [int] -and $note.format -isnot [long]) -or $note.format -ne 1 -or
            ($note.failures -isnot [int] -and $note.failures -isnot [long]) -or
            $note.failures -lt 0 -or $note.failures -gt [uint32]::MaxValue -or
            $note.panel_lost -isnot [bool]) { return 'unrecognized failure record' }
        if ($note.failures -lt 2) { return 'it works' }
        if ($note.panel_lost -or @(Get-StateFiles | Where-Object { (Read-Json $_).failure.panel_lost })) {
            return 'the second screen turned the built-in screen off before'
        }
        $cards = @(Get-PnpDevice | Where-Object { $_.Class -eq 'Display' -and $_.Present -and $_.InstanceId -notmatch '^(ROOT|SWD)\\' })
        if ($cards.Count -eq 1) { return }
        $screens = @((Read-Screens).Screens | Where-Object { $_ })
        if (!$cards -or !$screens) { return 'Windows does not say which graphics cards and screens it has' }
        if (@($screens | Where-Object { $_.Internal })) { return "$($cards.Count) graphics cards, and the built-in screen is on" }
    } catch { "that can't be read: $($_.Exception.Message)" }
}

# Puts the package on this device, and starts it. Ends the run when Windows needs a restart for
# that: the device's state says nothing until then, so nothing is taken back.
function Set-Package([string]$Id, [string]$Package) {
    if (Install-RootDevice $Id (Join-Path $env:windir "INF\$Package")) {
        $record.Boot = Get-Boot; Save-Record
        Write-Output "Windows finishes the Virtual Display Driver of $Id after a restart."
        exit 14
    }
    if ((Get-Inf (Get-Device $Id)) -ne $Package) { throw "Windows did not put the driver package $Package on $Id." }
}

# Whether the device runs on its driver within some ten seconds, with a monitor if one is asked for,
# and still does a moment later: Windows starts a driver that crashes again a few times. Monitors
# took under a second on a test laptop.
function Test-Runs([string]$Id, [switch]$WithMonitor) {
    for ($try = 0; $try -lt 20; $try++) {
        $device = Get-Device $Id
        if ($device -and [int]$device.Problem -eq 0 -and $device.Status -eq 'OK' -and (!$WithMonitor -or (Test-Monitor $Id))) {
            Start-Sleep -Milliseconds 1500
            $device = Get-Device $Id
            return ($device -and [int]$device.Problem -eq 0 -and $device.Status -eq 'OK')
        }
        Start-Sleep -Milliseconds 500
    }
    $false
}

function Test-Monitor([string]$Id) {
    $children = @((Get-PnpDeviceProperty -InstanceId $Id -KeyName 'DEVPKEY_Device_Children').Data | Where-Object { $_ })
    $children -and @(Get-PnpDevice | Where-Object { $children -contains $_.InstanceId -and $_.Status -eq 'OK' })
}

# Turns the device off, and checks that it is. Windows can refuse that right after an install.
function Disable-Device([string]$Id) {
    for ($try = 0; [int](Get-Device $Id).Problem -ne 22; $try++) {
        if ($try -eq 3) { throw "Windows did not turn the device $Id off." }
        if ($try) { Start-Sleep -Seconds 1 }
        try { Disable-PnpDevice -InstanceId $Id -Confirm:$false } catch { Write-Output "Could not turn $Id off: $($_.Exception.Message)" }
    }
}

# Puts the device the update changed back on the vendor's package, which Windows still has, and
# deletes the new one if Setup added it. The step stays recorded until the device is there, off.
function Undo-Update {
    $id = $record.Device
    if (Get-Device $id) {
        $package = @(Find-Package $formerHash)[0]
        if (!$package) { throw 'Windows no longer has the previous driver package.' }
        if ((Get-Inf (Get-Device $id)) -ne $package) { Set-Package $id $package }
        if (!(Test-Healthy (Get-Device $id))) { throw 'The previous driver does not work.' }
        Disable-Device $id
        Write-Output "The Virtual Display Driver of $id is the previous one."
    }
    $record.Step = ''; $record.Boot = 0; $record.Device = ''
    Remove-Packages
}

# A running device stays if there is one, else the lowest instance id.
function Get-Survivor { (Get-Working | Sort-Object { [int]$_.Problem -ne 0 }, InstanceId)[0].InstanceId }

# Removes the devices the rules allow beside the one that stays, which works, and exits. Devices
# start and stop meanwhile, so each one, and whether any device runs, is read again just before
# it goes, and the device that stays is chosen again from what is left.
function Complete-Repair([string]$Done) {
    $keep = Get-Survivor
    $failed = @()
    foreach ($id in @(Get-VddDevices | Where-Object { $_.InstanceId -ne $keep } | ForEach-Object { $_.InstanceId })) {
        $device = Get-Device $id
        if (!$device) { continue }
        # A working device goes only when it is off, this install's, and no device runs.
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

# Adds a device and starts it on the package. One that doesn't start goes again.
function Add-WorkingDevice([string]$Package) {
    $new = Add-Device
    try { Set-Package $new $Package } catch { Write-Host $_.Exception.Message }
    if (Test-Runs $new) { return }
    $script:refused = Test-Driverless (Get-Device $new)
    Remove-Device $new | Out-Null
    throw "$(if ($refused) { 'Windows did not bind the driver package to the new device' } else { 'Windows did not start the new Virtual Display Driver device' })."
}

try {
    if ($KeptPath -and (Test-Path $KeptPath)) { Remove-Item $KeptPath }
    $refused = $false; $fresh = $false
    $record = Read-Record
    $registration = Get-Registration
    $bundled = @(Get-InfHash $bundledInf)[0]
    if ($record.Boot -and $record.Boot -eq (Get-Boot)) {
        Write-Output 'Windows has not restarted since it asked to for the Virtual Display Driver.'
        exit 14
    }
    $restarted = $record.Boot
    $record.Boot = 0; $record.Marker = ''
    # An in-app update doesn't try this package again, unless Windows' prompt was answered after its
    # deadline: Windows has the package now, and the record says it is Setup's.
    $answered = !$record.Step -and $record.Packages -contains $bundled -and (Find-Package $bundled)
    $skip = $Silent -and $record.Refused -eq $bundled -and !$answered
    $devices = @(Get-VddDevices)
    $working = @($devices | Where-Object { Test-Healthy $_ })

    if ($Undo) {
        # The deadline passed. The package is refused when its own step ran out of time: its install,
        # update or prompt. The prompt stays open, and a late answer still adds it: it stays Setup's.
        $step = $record.Step
        $asked = $record.Packages -contains $bundled
        $unanswered = $asked -and !(Find-Package $bundled)
        if ($step -or $unanswered) { $record.Refused = $bundled; Save-Record }
        if ($step -eq 'install') { Undo-Install }
        if ($step -eq 'update') { Undo-Update }
        if ($asked) { $record.Packages = @($record.Packages | Where-Object { $_ -ne $bundled }) + $bundled; Save-Record }
        exit $(if ($step -eq 'update') { 0 } elseif ($unanswered) { 13 } else { 1 })
    }
    if ($Package) {
        Add-BundledPackage
        exit 0
    }

    $owned = Test-Owned $registration
    if ($Update) {
        $from = if ($devices.Count -eq 1 -and $working.Count -eq 1) { Get-Inf $working[0] }
        $new = $from -and (Find-Package $bundled) -contains $from
        $unfinished = $record.Step -eq 'update'
        if ($owned -and $new -and !$unfinished) {
            Write-Output 'The Virtual Display Driver is the one this Setup ships.'
            exit 0
        }
        if (!$owned -or !($new -or (Find-Package $formerHash) -contains $from) -or [int]$working[0].Problem -ne 22) {
            Write-Output "Not updating the Virtual Display Driver: installed by EternalMonitor $owned, devices $($devices.Count), working $($working.Count), package '$from', state $($working.Problem -join ' ')."
            exit 0
        }
        $id = $working[0].InstanceId
        # If the vendor's Setup was interrupted before registration, the only eligible
        # old package is still 25.05.03, identified above by its exact INF hash.
        $version = if ($registration) { $registration.DisplayVersion } else { '25.05.03' }
        $keep = Get-KeepReason $version
        if ($keep) {
            if ($unfinished) { Undo-Update }
            Write-Output "Not updating the Virtual Display Driver: $keep."
            exit 0
        }
        if ($skip) {
            # An earlier run may have failed to take all of it back.
            if ($unfinished) { Undo-Update }
            Write-Output 'Not updating the Virtual Display Driver: this package was refused or failed before. Running Setup by hand tries it again.'
            exit 0
        }
        $name = Get-BundledPackage
        # The device is this install's, and Uninstall removes it once it is on Setup's package.
        $record.Step = 'update'; $record.Device = $id; $record.Refused = ''
        if ($record.Devices -notcontains $id) { $record.Devices = @($record.Devices) + $id }
        Save-Record
        try {
            Repair-Settings
            if ($from -eq $name) { Enable-PnpDevice -InstanceId $id -Confirm:$false } else { Set-Package $id $name }
            if (!(Test-Runs $id -WithMonitor)) { throw 'The device did not start on the new driver package, or showed no monitor.' }
            Disable-Device $id
            $record.Step = ''; $record.Device = ''; Save-Record
            Write-Output "Updated the Virtual Display Driver of $id."
        } catch {
            Write-Output "Virtual Display Driver update failed, going back to the previous driver: $($_.Exception.Message)"
            $record.Refused = $bundled; Save-Record
            Undo-Update
        }
        exit 0
    }

    # What this PC has besides what an unfinished install or uninstall left.
    $others = @($devices | Where-Object { !(Test-Driverless $_) -and !(Test-Added $_) })
    $unfinished = $record.Step -eq 'install'
    # An uninstall that stopped before it removed the vendor's registration, or a new install that
    # Windows finished at the restart: still this install.
    if ($unfinished -and (($owned -and $registration) -or ($restarted -and @($working | Where-Object { Test-Added $_ })))) {
        $record.Step = ''; Save-Record
        $unfinished = $false
    } elseif ($unfinished -and ($registration -or $others -or $skip)) {
        Write-Output 'Taking back an unfinished Virtual Display Driver install.'
        Undo-Install
        $unfinished = $false
        $owned = Test-Owned $registration
        $devices = @(Get-VddDevices)
        $working = @($devices | Where-Object { Test-Healthy $_ })
    }
    if (!$unfinished -and $working.Count -eq 1 -and $devices.Count -eq 1) {
        Save-Kept $working[0].InstanceId
        Write-Output 'Virtual Display Driver device is installed.'
        exit 0
    }

    # No driver on this PC: nothing is registered, and no device has one.
    $fresh = $unfinished -or (!$owned -and !$registration -and !$others)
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
    if (!$fresh -and $working.Count -gt 0) { Complete-Repair 'Kept the Virtual Display Driver device' }

    # Nothing works. The vendor's package, if Windows still has it, asks nothing.
    $name = if (!$fresh) { @(Find-Package $formerHash)[0] }
    if (!$name -and $skip) {
        Write-Output 'Not installing the Virtual Display Driver: its package was refused or failed before. Running Setup by hand tries it again.'
        exit 16
    }
    if (!$name) { $name = Get-BundledPackage }
    if ($fresh) {
        $record.Step = 'install'; $record.Refused = ''; Save-Record
        Remove-AddedDevices
        if ($record.Devices) { throw 'Windows did not remove what an unfinished install left.' }
        Write-File $marker $ownInstall
        Add-Settings
        foreach ($device in @(Get-VddDevices | Where-Object { Test-Driverless $_ })) {
            try { Remove-Device $device.InstanceId } catch { Write-Output $_.Exception.Message }
        }
        Add-WorkingDevice $name
        if (!(Test-Monitor $record.Devices[0])) { Write-Output 'The new device runs, but shows no monitor yet.' }
        $record.Step = ''; Save-Record
        Complete-Repair 'Installed the Virtual Display Driver device:'
    }
    # A device whose driver package was deleted gets one in place. Nothing is removed if it fails.
    $bare = @($devices | Where-Object { $_.Present -and (Test-Driverless $_) })[0]
    if ($bare) {
        try { Set-Package $bare.InstanceId $name } catch { Write-Output $_.Exception.Message }
        if (Test-Runs $bare.InstanceId) { Complete-Repair 'Repaired the Virtual Display Driver by reinstalling its driver package:' }
    }
    # Still nothing works: add a device as the vendor install does. The broken ones go once it works.
    Add-WorkingDevice $name
    Complete-Repair 'Repaired the Virtual Display Driver device:'
} catch {
    [Console]::Error.WriteLine("Virtual Display Driver step failed: $($_.Exception.Message)")
    if ($record.Step -eq 'install') { $record.Refused = $bundled; Undo-Install }
    elseif ($refused) { $record.Refused = $bundled; Save-Record }
    exit $(if ($refused) { 13 } else { 1 })
}
