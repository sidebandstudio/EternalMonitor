# Pure script checks for the Setup step that repairs a Virtual Display Driver EternalMonitor
# installed, and for the step that records its devices. PnP, the registry, the Windows build,
# pnputil and the vendor's nefconw are replaced in this process, and the scripts run from a
# scratch copy; nothing is installed or removed.
param([string]$RepairPath, [string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($RepairPath) { $RepairPath } else { Join-Path $PSScriptRoot '..\scripts\vdd-driver-repair.ps1' }
$iss = Get-Content -Raw $(if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' })
$root = Join-Path $env:TEMP ('em-driver-repair-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force "$root\scripts", "$root\driver", "$root\vendor" | Out-Null
$script = "$root\scripts\vdd-driver-repair.ps1"
Copy-Item $source $script
$recordScript = "$root\scripts\vdd-driver-record.ps1"
Copy-Item (Join-Path $PSScriptRoot '..\scripts\vdd-driver-record.ps1') $recordScript
$record = "$root\driver\eternalmonitor-devices.txt"
$snapshot = "$root\devices-before.txt"
$vendor = "$root\vendor"
$nefcon = "$vendor\nefconw.exe"
$inf = "$vendor\MttVDD.inf"
$marker = "$root\driver\installed-by-eternalmonitor.txt"

function Reset-Fixture {
    foreach ($file in $nefcon, $inf) { [IO.File]::WriteAllText($file, 'test fixture; never executed') }
    [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n25.05.03")
    # No device record: an install from before it, until a case writes one.
    foreach ($file in $record, $snapshot) { if (Test-Path $file) { Remove-Item $file } }
    $global:EMRepair = @{
        Registration = [pscustomobject]@{InstallLocation=$vendor; DisplayVersion='25.05.03'}
        Calls = @(); Next = 1
        # The driver package in the Windows driver store, which binds to new devices.
        InStore = $true; StageExit = 0
        # Whether a device the package binds to then starts.
        NewStarts = $true
        # Devices pnputil reports removing that stay (259 or a pending restart), and devices it
        # reports removing that stay registered but no longer present.
        Sticky = @(); Phantom = @()
        Build = '22631'
        Devices = @([pscustomobject]@{InstanceId='PCI\GPU';HardwareID=@('PCI\GPU');Class='Display';Inf='oem1.inf';Problem=0;Present=$true})
    }
}
# A device without a driver has no class (Windows reports it as Unknown) once its package
# is gone from the driver store; one with a driver is a Display device.
function Add-Vdd([string]$Inf, [int]$Problem) {
    $id = 'ROOT\DISPLAY\{0:D4}' -f ($global:EMRepair.Next++)
    $global:EMRepair.Devices += [pscustomobject]@{InstanceId=$id;HardwareID=@('Root\MttVDD');Class=$(if ($Inf) { 'Display' } else { '' });Inf=$(if ($Inf) { $Inf } else { $null });Problem=$Problem;Present=$true}
    $id
}
function Get-Vdd { @($global:EMRepair.Devices | Where-Object { $_.Present -and $_.HardwareID -contains 'Root\MttVDD' }) }
# All classes: a Display-only query misses the classless devices. One instance is looked up
# whether present or not.
function Get-PnpDevice {
    [CmdletBinding()] param([string]$Class,[switch]$PresentOnly,[string]$InstanceId)
    if ($InstanceId) { return $global:EMRepair.Devices | Where-Object { $_.InstanceId -eq $InstanceId } }
    if ($Class -or !$PresentOnly) { throw 'Must query present devices of every class' }
    $global:EMRepair.Devices | Where-Object { $_.Present }
}
function Get-CimInstance {
    [CmdletBinding()] param([string]$ClassName)
    if ($ClassName -ne 'Win32_OperatingSystem') { throw "Unexpected CIM class $ClassName" }
    [pscustomobject]@{BuildNumber=$global:EMRepair.Build}
}
function Get-PnpDeviceProperty {
    [CmdletBinding()] param([string]$InstanceId,[string]$KeyName)
    $device = $global:EMRepair.Devices | Where-Object { $_.InstanceId -eq $InstanceId }
    $value = switch ($KeyName) {
        'DEVPKEY_Device_DriverInfPath' { $device.Inf }
        default { throw "Unexpected property $KeyName" }
    }
    [pscustomobject]@{Data=$value}
}
function Get-ItemProperty { [CmdletBinding()] param([string[]]$Path) $global:EMRepair.Registration }
# Binds the staged package to every driverless device, as Windows does.
function Bind-Driverless {
    foreach ($device in Get-Vdd | Where-Object { !$_.Inf }) {
        $device.Inf = 'oem40.inf'; $device.Class = 'Display'
        $device.Problem = if ($global:EMRepair.NewStarts) { 0 } else { 43 }
    }
}
function global:pnputil.exe {
    $verb = $args[0]
    $global:EMRepair.Calls += "pnputil $verb $(if ($verb -eq '/remove-device') { $args[1] })".Trim()
    switch ($verb) {
        '/add-driver' {
            if ($args[1] -ne $inf -or $args[2] -ne '/install') { throw "Bad add-driver: $args" }
            $global:LASTEXITCODE = $global:EMRepair.StageExit
            if ($global:EMRepair.StageExit -in @(0, 3010)) { $global:EMRepair.InStore = $true; Bind-Driverless }
        }
        '/remove-device' {
            $id = $args[1]
            if ($global:EMRepair.Sticky -contains $id) { $global:LASTEXITCODE = 259; return }
            if ($global:EMRepair.Phantom -contains $id) {
                ($global:EMRepair.Devices | Where-Object { $_.InstanceId -eq $id }).Present = $false
                $global:LASTEXITCODE = 0; return
            }
            $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object { $_.InstanceId -ne $id })
            $global:LASTEXITCODE = 0
        }
        default { throw "Unexpected pnputil $verb" }
    }
}
# nefconw 1.10.0. --remove-device-node looks up a compatible driver before it removes
# anything, so it fails while a device has no driver and the store has no package.
function Start-Process {
    [CmdletBinding()] param([string]$FilePath,[string]$ArgumentList,[switch]$Wait,[switch]$PassThru,[string]$WindowStyle)
    if ($FilePath -ne $nefcon -or !$Wait -or !$PassThru) { throw "Unexpected process $FilePath" }
    $verb = $ArgumentList.Split(' ')[0]
    $global:EMRepair.Calls += "nefconw $verb"
    $exit = 0
    switch ($verb) {
        '--create-device-node' {
            if ($ArgumentList -notmatch '--hardware-id Root\\MttVDD --class-name Display --class-guid 4D36E968') { throw "Bad create: $ArgumentList" }
            Add-Vdd $null 28 | Out-Null
        }
        '--remove-device-node' {
            if (!$global:EMRepair.InStore -and (Get-Vdd | Where-Object { !$_.Inf })) { $exit = 1 }
            else { $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object { $_.HardwareID -notcontains 'Root\MttVDD' }) }
        }
        '--install-driver' { $global:EMRepair.InStore = $true; Bind-Driverless }
        default { throw "Unexpected nefconw verb $verb" }
    }
    [pscustomobject]@{ExitCode=$exit}
}
# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}
# Setup ships both steps, saves the devices before the vendor setup and records them after it,
# writes the marker and the record before its check and before the repair, runs the repair
# before the tasks disable the device, also when the existing driver is preserved, names each
# outcome, and goes on when extra devices are kept.
function Get-SetupFailures([string]$Text) {
    $failures = @()
    foreach ($name in 'vdd-driver-repair', 'vdd-driver-record') {
        if ($Text -notmatch "Source: `"scripts\\$name\.ps1`"; DestDir: `"\{app\}\\scripts`"") { $failures += "Setup does not install $name.ps1" }
    }
    if ($Text -notmatch '(?m)^Type: files; Name: "\{app\}\\driver\\eternalmonitor-devices\.txt"') { $failures += 'Uninstall leaves the device record' }
    $vendor = ($Text -split "\r?\n") | Where-Object { $_ -match '^Filename: "\{app\}\\driver\\vdd-setup-x64\.exe"' }
    if (@($vendor).Count -ne 1 -or $vendor -notmatch 'BeforeInstall: SaveVddDevices;' -or $vendor -notmatch 'AfterInstall: RecordVddOwnership') {
        $failures += 'Setup does not save the devices before the vendor setup and record them after it'
    }
    $save = [regex]::Match((Get-Routine $Text 'procedure SaveVddDevices;'), "vdd-driver-record\.ps1', '-Action save -Path `"' \+ ExpandConstant\('([^']+)'\)")
    $own = Get-Routine $Text 'procedure RecordVddOwnership;'
    $recordCall = [regex]::Match($own, "vdd-driver-record\.ps1', '-Action record -Path `"' \+ ExpandConstant\('([^']+)'\)")
    $markerAt = $own.IndexOf('installed-by-eternalmonitor.txt')
    $verifyAt = $own.IndexOf('VerifyVddDriver;')
    if (!$save.Success -or !$recordCall.Success -or $save.Groups[1].Value -cne $recordCall.Groups[1].Value -or
        $markerAt -lt 0 -or $recordCall.Index -lt $markerAt -or $verifyAt -lt $recordCall.Index) {
        $failures += 'Setup does not write the marker, then the record from the saved devices, then check the driver'
    }
    $tasks = ($Text -split "\r?\n") | Where-Object { $_ -match 'vdd-tasks-setup\.ps1' -and $_ -match '^Filename:' }
    $prepare = Get-Routine $Text 'procedure PrepareVddTasks;'
    if ($tasks -notmatch 'BeforeInstall: PrepareVddTasks' -or $tasks -match 'Check: NeedsVddInstall' -or
        $prepare -notmatch 'RepairVddDriver;') {
        $failures += 'Setup does not repair a preserved driver before registering the tasks'
    }
    $code = Get-Routine $Text 'procedure RepairVddDriver;'
    if ($code -notmatch 'vdd-driver-repair\.ps1' -or $code -notmatch "10: Message := 'Another app installed" -or
        $code -notmatch '11: Message' -or $code -notmatch 'FailVddStep\(Message\);' -or
        $code -notmatch '(?s)if ExitCode = 12 then begin\s*Log\([^;]*\);\s*exit;\s*end;') {
        $failures += 'Setup does not report each repair failure, or fails when extra devices are kept'
    }
    $failures
}
function Invoke-Repair {
    $global:LASTEXITCODE = 0
    try { & $script 2>$null | Out-Null } catch { $global:LASTEXITCODE = "threw: $($_.Exception.Message)" }
    $LASTEXITCODE
}
function Invoke-Record([string]$Action) {
    $global:LASTEXITCODE = 0
    try { & $recordScript -Action $Action -Path $snapshot 2>$null | Out-Null } catch { $global:LASTEXITCODE = "threw: $($_.Exception.Message)" }
    $LASTEXITCODE
}
$failures = @()
function Expect([string]$Case, $Code, [string]$Calls, [scriptblock]$State = { $true }) {
    $actual = Invoke-Repair
    $ran = $global:EMRepair.Calls -join ', '
    if ("$actual" -ne "$Code" -or $ran -ne $Calls -or !(& $State)) {
        $script:failures += "$Case`: exit $actual (want $Code), ran [$ran] (want [$Calls]), devices $((Get-Vdd | ForEach-Object { "$($_.InstanceId):$($_.Inf):$($_.Problem)" }) -join ' '), record [$((Get-Record) -join ' ')]"
    }
}
function Working { @(Get-Vdd | Where-Object { $_.Inf -and $_.Problem -in @(0, 22) }) }
# The next Setup run, on the devices this one left.
function Rerun { $global:EMRepair.Calls = @(); $global:EMRepair.Sticky = @(); $global:EMRepair.Phantom = @() }
function Only([string]$Id) { @(Get-Vdd).Count -eq 1 -and (Working).InstanceId -eq $Id }
function Set-Record([string[]]$Ids) { [IO.File]::WriteAllLines($record, $Ids) }
function Get-Record { if (Test-Path $record) { @([IO.File]::ReadAllLines($record) | Where-Object { $_ }) } }
function Recorded([string[]]$Ids) { ((Get-Record | Sort-Object) -join ' ') -eq (($Ids | Sort-Object) -join ' ') }
# The vendor setup: it adds a device and binds the package to every device without a driver.
function Invoke-VendorSetup { Add-Vdd $null 28 | Out-Null; Bind-Driverless }
$stage = 'pnputil /add-driver'
$d1 = 'ROOT\DISPLAY\0001'; $d2 = 'ROOT\DISPLAY\0002'; $d3 = 'ROOT\DISPLAY\0003'
try {
    # Between streams the device is off with code 22; running is fine too.
    foreach ($problem in 22, 0) {
        Reset-Fixture; Add-Vdd 'oem33.inf' $problem | Out-Null
        Expect "working device, code $problem" 0 '' { !(Test-Path $record) }
    }
    # A working device next to a broken one: the broken one goes, without staging anything.
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 22; $bad = Add-Vdd 'oem33.inf' 43
    Expect 'working and broken devices' 0 "pnputil /remove-device $bad" { Only $good }
    # The vendor setup added a device beside one whose package was deleted, and bound only
    # its own: the classless one is found and removed too.
    Reset-Fixture; $orphan = Add-Vdd $null 0; $good = Add-Vdd 'oem33.inf' 0
    Expect 'working device beside a classless one' 0 "pnputil /remove-device $orphan" { Only $good }

    # Two working devices make two monitors, which Windows clones (#302).
    # Before the record existed: an extra that is off is EternalMonitor's, and the record
    # starts with the device that stays.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'legacy, extra off' 0 "pnputil /remove-device $d2" { (Only $d1) -and (Recorded $d1) }
    Rerun; Expect 'legacy, extra off, rerun' 0 '' { Only $d1 }
    # A recorded extra goes even while it runs.
    Reset-Fixture; Add-Vdd 'oem33.inf' 0 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null; Set-Record $d1, $d2
    Expect 'recorded extra running' 0 "pnputil /remove-device $d2" { (Only $d1) -and (Recorded $d1) }
    # Another device for the installed package, which is running and not recorded: both stay,
    # and Setup is told so with its own exit code. The same before the record existed.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null; Set-Record $d1
    Expect 'recorded device off, other running' 12 '' { @(Working).Count -eq 2 -and (Recorded $d1) }
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'legacy, other running' 12 '' { @(Working).Count -eq 2 -and (Recorded $d1) }
    # Once recorded, an unrecorded device that is off stays too, and a recorded one stays
    # over a lower instance id.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Set-Record $d2
    Expect 'recorded device kept over a lower id' 12 '' { @(Working).Count -eq 2 -and (Recorded $d2) }

    # Each extra is tried, and one that stays fails the run with the working device kept.
    # It is recorded, so the next run removes it.
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 22; $stuck = Add-Vdd 'oem33.inf' 22; $extra = Add-Vdd $null 0
    $global:EMRepair.Sticky = @($stuck)
    Expect 'extra device not removed' 1 "pnputil /remove-device $stuck, pnputil /remove-device $extra" {
        @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 2 -and (Recorded $good, $stuck) }
    Rerun; Expect 'extra device not removed, retried' 0 "pnputil /remove-device $stuck" { (Only $good) -and (Recorded $good) }
    Rerun; Expect 'extra device not removed, done' 0 '' { Only $good }
    # A removal that leaves the device registered but not present is not a removal.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.Phantom = @($d2)
    Expect 'extra device still registered' 1 "pnputil /remove-device $d2" { (Only $d1) -and (Recorded $d1, $d2) }

    # Windows 10 before build 19041 has no pnputil /remove-device: nothing is removed, and
    # Setup goes on.
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'old build, extra off' 12 '' { @(Working).Count -eq 2 }
    Reset-Fixture; $global:EMRepair.Build = '18363'; $global:EMRepair.InStore = $false; Add-Vdd $null 28 | Out-Null; Add-Vdd $null 28 | Out-Null
    Expect 'old build, driverless devices' 12 $stage { @(Working).Count -eq 2 }
    # Nor is a broken device replaced, which would need removing it.
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'old build, driver error' 1 $stage { @(Get-Vdd).Count -eq 1 }

    # A fresh install. The vendor setup adds a device and binds the package to one whose
    # package was deleted, so both run: both are recorded, and one stays.
    Reset-Fixture; Add-Vdd $null 0 | Out-Null
    if ((Invoke-Record save) -ne 0) { $failures += 'fresh install: saving the devices failed' }
    Invoke-VendorSetup
    if ((Invoke-Record record) -ne 0 -or !(Recorded $d1, $d2)) { $failures += "fresh install: recorded [$((Get-Record) -join ' ')], want [$d1 $d2]" }
    Expect 'fresh install beside a deleted package' 0 "pnputil /remove-device $d2" { (Only $d1) -and (Recorded $d1) }
    # A device that worked before the vendor setup is not recorded, and stays.
    Reset-Fixture; Add-Vdd 'oem33.inf' 0 | Out-Null
    Invoke-Record save | Out-Null; Invoke-VendorSetup
    if ((Invoke-Record record) -ne 0 -or !(Recorded $d2)) { $failures += "fresh install beside a working device: recorded [$((Get-Record) -join ' ')], want [$d2]" }
    Expect 'fresh install beside a working device' 12 '' { @(Working).Count -eq 2 }
    # Without the saved list nothing is recorded.
    Reset-Fixture; Invoke-VendorSetup
    if ((Invoke-Record record) -eq 0 -or (Test-Path $record)) { $failures += 'fresh install without the saved list: recorded anyway' }

    # A driver another app installed is never changed, extra devices included: they work,
    # so Setup goes on.
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'no ownership marker' 10 '' { @(Get-Vdd).Count -eq 1 }
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not owned, extra devices' 0 '' { @(Get-Vdd).Count -eq 3 -and @(Working).Count -eq 2 -and !(Test-Path $record) }
    Reset-Fixture; [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n24.12.24")
    Expect 'vendor install changed since Setup recorded it' 10 ''
    Reset-Fixture; $global:EMRepair.Registration = $null
    Expect 'no vendor registration' 10 ''
    Reset-Fixture; Remove-Item $nefcon
    Expect 'vendor files missing' 11 ''

    # Driverless device and the package gone from the driver store: staging the package
    # binds it, and nothing is removed. nefconw's remove fails in this state.
    Reset-Fixture; $global:EMRepair.InStore = $false; $kept = Add-Vdd $null 28
    Expect 'driverless device, package missing' 0 $stage { (Working).InstanceId -eq $kept }
    # Several such devices: the package binds to all of them, and they run. They did not work
    # before this run, so one stays and the rest go, record or not.
    foreach ($withRecord in $false, $true) {
        Reset-Fixture; $global:EMRepair.InStore = $false; Add-Vdd $null 28 | Out-Null; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 | Out-Null
        if ($withRecord) { Set-Record @() }
        Expect "driverless devices, package missing, record=$withRecord" 0 "$stage, pnputil /remove-device $d2, pnputil /remove-device $d3" { Only $d1 }
    }
    # Removed in Device Manager, with or without its package. The new device is recorded.
    foreach ($inStore in $true, $false) {
        Reset-Fixture; $global:EMRepair.InStore = $inStore
        Expect "missing device, package in store=$inStore" 0 "$stage, nefconw --create-device-node, $stage" { (Only $d1) -and (Recorded $d1) }
    }
    # A device with a driver error is replaced, and removed only once the new one works.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43
    Expect 'driver error' 0 "$stage, nefconw --create-device-node, $stage, pnputil /remove-device $old" {
        (Only $d2) -and (Recorded $d2) }
    # The replacement fails too: only the device this run added is removed.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false
    Expect 'replacement fails' 1 "$stage, nefconw --create-device-node, $stage, pnputil /remove-device $d2" {
        @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].InstanceId -eq $old -and @(Get-Vdd)[0].Problem -eq 43 -and !(Get-Record) }
    # pnputil reports removing a broken device that stays: not a success.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.Sticky = @($old)
    Expect 'broken device not removed' 1 "$stage, nefconw --create-device-node, $stage, pnputil /remove-device $old" {
        @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    # The next run keeps the replacement and removes the broken device.
    Rerun; Expect 'broken device not removed, retried' 0 "pnputil /remove-device $old" { Only $d2 }
    # The same when undoing a replacement that did not start: it stays recorded.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false; $global:EMRepair.Sticky = @($d2)
    Expect 'failed replacement not removed' 1 "$stage, nefconw --create-device-node, $stage, pnputil /remove-device $d2" { Recorded $d2 }
    # Windows rejects the package: nothing else happens.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 52; $global:EMRepair.StageExit = 5
    Expect 'package rejected' 1 $stage { @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].Problem -eq 52 }
    # A restart-required result still counts once the device works.
    Reset-Fixture; $global:EMRepair.StageExit = 3010
    Expect 'restart required' 0 "$stage, nefconw --create-device-node, $stage"
    # A rerun after a repair changes nothing.
    $global:EMRepair.Calls = @(); $global:EMRepair.StageExit = 0
    Expect 'rerun' 0 ''

    $failures += @(Get-SetupFailures $iss)
    # Each broken copy of Setup must fail.
    $broken = [ordered]@{
        'devices not saved' = $iss.Replace('BeforeInstall: SaveVddDevices; ', '')
        'record not shipped' = $iss.Replace('Source: "scripts\vdd-driver-record.ps1"', 'Source: "scripts\other.ps1"')
        'record left after uninstall' = $iss.Replace('Type: files; Name: "{app}\driver\eternalmonitor-devices.txt"', '')
        'saved list path differs' = $iss.Replace("'-Action record -Path `"' + ExpandConstant('{tmp}\vdd-devices-before.txt')", "'-Action record -Path `"' + ExpandConstant('{tmp}\other.txt')")
        'check before the marker' = [regex]::Replace($iss, '(?s)(procedure RecordVddOwnership;.*?\nbegin\r?\n)', "`$1  VerifyVddDriver;`n")
        'record before the marker' = [regex]::Replace($iss, '(?s)(procedure RecordVddOwnership;.*?\nbegin\r?\n)', "`$1  RunVddTaskStep('vdd-driver-record.ps1', '-Action record -Path `"' + ExpandConstant('{tmp}\vdd-devices-before.txt') + '`"', 'x');`n")
        'kept extras fail Setup' = $iss.Replace('if ExitCode = 12 then begin', 'if ExitCode = 13 then begin')
    }
    foreach ($case in $broken.Keys) {
        if ($broken[$case] -ceq $iss) { $failures += "The '$case' copy is the real Setup; update this test" }
        elseif (!@(Get-SetupFailures $broken[$case])) { $failures += "The Setup checks pass a broken copy: $case" }
    }
    if ($failures) { throw "Repair checks failed:`n  " + ($failures -join "`n  ") }
    Write-Output "PASS: working, working beside broken, beside classless, legacy extra off, recorded extra running, unrecorded running kept (recorded and legacy), recorded kept over lower id, extra not removed and retried, still registered, old build (off, driverless, driver error), fresh install (deleted package, working device, no saved list), not owned, not owned with extras, changed, unregistered, files missing, driverless with package gone (record or not), missing device, driver error, failed replacement, removal not done and retried, rejected package, restart, rerun, Setup wiring; $($broken.Count) broken Setup copies rejected"
} finally {
    Remove-Item $root -Recurse -Force
    Remove-Item function:global:pnputil.exe -ErrorAction SilentlyContinue
    Remove-Variable EMRepair -Scope Global -ErrorAction SilentlyContinue
    $global:LASTEXITCODE = 0
}
