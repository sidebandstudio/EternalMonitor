# Pure script checks for the Setup step that installs the Virtual Display Driver, repairs and
# updates one EternalMonitor installed and removes extra devices, and for its wiring in Setup. PnP,
# the registry, pnputil and the calls that add and remove a device are replaced in this process, and
# the script runs from a scratch copy; nothing is installed or removed.
param([string]$RepairPath, [string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($RepairPath) { $RepairPath } else { Join-Path $PSScriptRoot '..\scripts\vdd-driver-repair.ps1' }
$iss = Get-Content -Raw $(if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' })
$root = Join-Path $env:TEMP ('em-driver-repair-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force "$root\scripts", "$root\driver", "$root\vendor", "$root\windows\INF" | Out-Null
# The driver store is the INFs published in %windir%\INF, here a scratch folder: oem33 is a copy
# of the vendor's MttVDD.inf, oem50 will be one of Setup's, oem77 is another app's.
$windir = $env:windir
$env:windir = "$root\windows"
$store = "$root\windows\INF"
[IO.File]::WriteAllText("$store\oem77.inf", 'another package')
$script = "$root\scripts\vdd-driver-repair.ps1"
Copy-Item $source $script
# The shared functions, with the calls that change the PC replaced and the driver's folder moved.
[IO.File]::WriteAllText("$root\scripts\vdd-device.ps1", [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\scripts\vdd-device.ps1')) + @'

$settingsFolder = Join-Path $PSScriptRoot '..\settings'
function Add-RootDevice { $global:EMRepair.Calls += 'add'; Add-Vdd $null 28 'Display' }
function Remove-RootDevice([string]$Id) { Invoke-RemoveFixture $Id }
'@)
$vendor = "$root\vendor"
$inf = "$vendor\MttVDD.inf"
$bundled = "$root\driver\MttVDD.inf"
[IO.File]::WriteAllText($bundled, 'MttVDD 26.12.3')
[IO.File]::WriteAllText("$root\driver\vdd_settings.xml", 'defaults')
$settings = "$root\settings\vdd_settings.xml"
$marker = "$root\driver\installed-by-eternalmonitor.txt"
$keptFile = "$root\kept.txt"

function Reset-Fixture {
    [IO.File]::WriteAllText($inf, 'MttVDD 25.05.03')
    [IO.File]::WriteAllText("$store\oem33.inf", 'MttVDD 25.05.03')
    Remove-Item "$store\oem50.inf", $settings -ErrorAction SilentlyContinue
    [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n25.05.03")
    [IO.File]::WriteAllText($keptFile, 'left by an earlier run')
    $global:EMRepair = @{
        Registration = [pscustomobject]@{InstallLocation=$vendor; DisplayVersion='25.05.03'}
        Calls = @(); Next = 1
        # What adding a package returns, and whether deleting Setup's fails.
        StageExit = 0; DeleteExit = 0
        # Whether a device the package binds to then starts.
        NewStarts = $true
        # Devices Windows reports removing that stay, devices it reports removing that stay
        # registered but no longer present, and a PnP query that fails once, right after a removal.
        Sticky = @(); Phantom = @(); FailQueryAfterRemove = $false; QueryFails = $false
        # Devices Windows reports removing that stay registered without their hardware ids.
        Stripped = @()
        # Whether staging binds the package to any device.
        BindsNothing = $false
        # Device changes made during the removal of a device.
        OnRemove = @{}
        # Device changes made while the script checks a device's package, or reads whether any
        # device runs just before a removal; each gets the instance id whose driver is read.
        OnPackageCheck = $null; OnRunningCheck = $null
        Devices = @([pscustomobject]@{InstanceId='PCI\GPU';HardwareID=@('PCI\GPU');Class='Display';Inf='oem1.inf';Problem=0;Present=$true})
    }
}
# A device without a driver has no class once its package is gone from the driver store
# (Windows reports it as Unknown), and one just added is a Display device with none.
function Add-Vdd([string]$Inf, [int]$Problem, [string]$Class = $(if ($Inf) { 'Display' } else { '' })) {
    $id = 'ROOT\DISPLAY\{0:D4}' -f ($global:EMRepair.Next++)
    $global:EMRepair.Devices += [pscustomobject]@{InstanceId=$id;HardwareID=@('Root\MttVDD');Class=$Class;Inf=$(if ($Inf) { $Inf } else { $null });Problem=$Problem;Present=$true;Status='OK'}
    $id
}
function Get-Vdd { @($global:EMRepair.Devices | Where-Object { $_.HardwareID -contains 'Root\MttVDD' }) }
# Every device, present or not, in every class.
function Get-PnpDevice {
    [CmdletBinding()] param([string]$Class,[switch]$PresentOnly,[string]$InstanceId)
    if ($Class -or $PresentOnly -or $InstanceId) { throw 'Must query every device' }
    if ($global:EMRepair.QueryFails) { $global:EMRepair.QueryFails = $false; throw 'Generic failure' }
    $global:EMRepair.Devices
}
function Get-PnpDeviceProperty {
    [CmdletBinding()] param([string]$InstanceId,[string]$KeyName)
    $callers = @((Get-PSCallStack).FunctionName)
    if ($global:EMRepair.OnPackageCheck -and $callers -contains 'Test-OwnPackage') { & $global:EMRepair.OnPackageCheck $InstanceId }
    if ($global:EMRepair.OnRunningCheck -and $callers -contains 'Get-Working' -and $callers -notcontains 'Get-Survivor') {
        & $global:EMRepair.OnRunningCheck $InstanceId
    }
    $device = $global:EMRepair.Devices | Where-Object { $_.InstanceId -eq $InstanceId }
    $value = switch ($KeyName) {
        'DEVPKEY_Device_DriverInfPath' { $device.Inf }
        default { throw "Unexpected property $KeyName" }
    }
    [pscustomobject]@{Data=$value}
}
function Get-ItemProperty { [CmdletBinding()] param([string[]]$Path) $global:EMRepair.Registration }
function Set-Vdd([string]$Id, [string]$Property, $Value) { ($global:EMRepair.Devices | Where-Object InstanceId -eq $Id).$Property = $Value }
# A staged package binds to every device without a driver, which start, and Setup's, the newer one,
# also to devices on another package, which stay on or off.
function Bind-Package([string]$Name, [bool]$Newest) {
    if ($global:EMRepair.BindsNothing) { return }
    foreach ($device in Get-Vdd | Where-Object { !$_.Inf -or $Newest }) {
        if (!$device.Inf) { $device.Class = 'Display'; $device.Problem = if ($global:EMRepair.NewStarts) { 0 } else { 43 } }
        $device.Inf = $Name
    }
}
function global:pnputil.exe {
    $verb = $args[0]
    $which = if ($args[1] -eq $bundled) { ' new' } elseif ($args[1] -eq 'oem50.inf') { ' new' } else { '' }
    $global:EMRepair.Calls += "pnputil $verb$which"
    switch ($verb) {
        '/add-driver' {
            if ($args[1] -notin $inf, $bundled -or $args[2] -ne '/install') { throw "Bad add-driver: $args" }
            $global:LASTEXITCODE = $global:EMRepair.StageExit
            if ($global:EMRepair.StageExit -in @(0, 3010)) {
                $name = if ($which) { 'oem50.inf' } else { 'oem33.inf' }
                Copy-Item $args[1] "$store\$name"
                Bind-Package $name ([bool]$which)
            }
        }
        '/delete-driver' {
            if ($args[1] -ne 'oem50.inf' -or $args[2] -ne '/uninstall') { throw "Bad delete-driver: $args" }
            $global:LASTEXITCODE = $global:EMRepair.DeleteExit
            if ($global:EMRepair.DeleteExit) { return }
            Remove-Item "$store\oem50.inf"
            foreach ($device in Get-Vdd | Where-Object Inf -eq 'oem50.inf') {
                $device.Inf = if (Test-Path "$store\oem33.inf") { 'oem33.inf' } else { $null }
                if (!$device.Inf) { $device.Class = '' }
            }
        }
        default { throw "Unexpected pnputil $verb" }
    }
}
function Invoke-RemoveFixture([string]$Id) {
    $global:EMRepair.Calls += "remove $Id"
    if ($global:EMRepair.OnRemove[$Id]) { & $global:EMRepair.OnRemove[$Id] }
    if ($global:EMRepair.Sticky -contains $Id) { }
    elseif ($global:EMRepair.Stripped -contains $Id) { Set-Vdd $Id HardwareID @() }
    elseif ($global:EMRepair.Phantom -contains $Id) { Set-Vdd $Id Present $false }
    else { $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object { $_.InstanceId -ne $Id }) }
    if ($global:EMRepair.FailQueryAfterRemove) { $global:EMRepair.QueryFails = $true }
}
# A device starts on Setup's package only while NewStarts says so; the vendor's always does.
function Enable-PnpDevice {
    [CmdletBinding(SupportsShouldProcess)] param([string]$InstanceId)
    $global:EMRepair.Calls += 'on'
    if ($global:EMRepair.EnableThrows) { throw 'Generic failure' }
    $device = Get-Vdd | Where-Object InstanceId -eq $InstanceId
    $device.Problem = if ($device.Inf -eq 'oem50.inf' -and !$global:EMRepair.NewStarts) { 43 } else { 0 }
}
function Disable-PnpDevice { [CmdletBinding(SupportsShouldProcess)] param([string]$InstanceId) $global:EMRepair.Calls += 'off'; Set-Vdd $InstanceId Problem 22 }
function Start-Sleep { param([int]$Seconds) }
function Remove-ItemProperty { [CmdletBinding()] param([string]$Path, [string]$Name) }
function Invoke-Repair([hashtable]$Arguments) {
    $global:LASTEXITCODE = 0
    try { & $script @Arguments 2>$null | Out-Null } catch { $global:LASTEXITCODE = "threw: $($_.Exception.Message)" }
    $LASTEXITCODE
}
$failures = @()
function Show-Vdd { (Get-Vdd | ForEach-Object { "$($_.InstanceId):$($_.Class):$($_.Inf):$($_.Problem)$(if (!$_.Present) { ':gone' })" }) -join ' ' }
# Runs the repair as Setup does, with -KeptPath unless other arguments are given. $Kept is the
# id it must name, '' for none, or '*' to skip that check.
function Expect([string]$Case, $Code, [string]$Calls, [string]$Kept, [scriptblock]$State = { $true }, [hashtable]$Arguments = @{KeptPath=$keptFile}) {
    $actual = Invoke-Repair $Arguments
    $ran = $global:EMRepair.Calls -join ', '
    $named = if (Test-Path $keptFile) { [IO.File]::ReadAllText($keptFile) } else { '' }
    if ("$actual" -ne "$Code" -or $ran -ne $Calls -or ($Kept -ne '*' -and $named -ne $Kept) -or !(& $State)) {
        $script:failures += "$Case`: exit $actual (want $Code), ran [$ran] (want [$Calls]), kept '$named' (want '$Kept'), devices $(Show-Vdd)"
    }
}
function Working { @(Get-Vdd | Where-Object { $_.Present -and $_.Class -eq 'Display' -and $_.Inf -and $_.Problem -in @(0, 22) }) }
# The next Setup run, on the devices this one left.
function Rerun { $global:EMRepair.Calls = @(); $global:EMRepair.Sticky = @(); $global:EMRepair.Phantom = @(); $global:EMRepair.FailQueryAfterRemove = $false; $global:EMRepair.QueryFails = $false }
function Only([string]$Id) { @(Get-Vdd).Count -eq 1 -and (Working).InstanceId -eq $Id }
function Removes([string[]]$Ids) { ($Ids | ForEach-Object { "remove $_" }) -join ', ' }
# The vendor's package, which Windows still has unless a case deletes it, and Setup's own.
$stage = 'pnputil /add-driver'; $stageNew = 'pnputil /add-driver new'; $undo = 'pnputil /delete-driver new'
function Stored { (Test-Path "$store\oem33.inf"), (Test-Path "$store\oem50.inf") -join ' ' }
$d1 = 'ROOT\DISPLAY\0001'; $d2 = 'ROOT\DISPLAY\0002'; $d3 = 'ROOT\DISPLAY\0003'; $d4 = 'ROOT\DISPLAY\0004'

# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}
# Setup ships the step, installs or repairs the driver before the tasks disable the device, updates
# it after that and before the check, whatever the update returns, checks only the device the repair
# kept, names each outcome, and goes on when extra devices are kept.
function Get-SetupFailures([string]$Text) {
    $failures = @()
    foreach ($file in 'vdd-driver-repair', 'vdd-device') {
        if ($Text -notmatch "Source: `"scripts\\$file\.ps1`"; +DestDir: `"\{app\}\\scripts`"") { $failures += "Setup does not install $file.ps1" }
    }
    if ($Text -match '(?m)^Filename: "\{app\}\\driver\\') { $failures += 'Setup runs a driver setup of its own: Windows would ask about two packages' }
    if ((Get-Routine $Text 'procedure FinishVddTasks;') -notmatch "(?s)'-Action disable'[^;]*;.*if not VddFailedBeforeTasks then begin\s*RunVddTaskStep\('vdd-driver-repair\.ps1', '-Update', [^;]*;\s*VerifyVddDriver;\s*end;") {
        $failures += 'Setup does not update the driver once the display is off, before the check'
    }
    $tasks = ($Text -split "\r?\n") | Where-Object { $_ -match 'vdd-tasks-setup\.ps1' -and $_ -match '^Filename:' }
    $prepare = Get-Routine $Text 'procedure PrepareVddTasks;'
    if ($tasks -notmatch 'BeforeInstall: PrepareVddTasks' -or
        $prepare -notmatch 'RepairVddDriver;') {
        $failures += 'Setup does not repair a preserved driver before registering the tasks'
    }
    $repair = Get-Routine $Text 'procedure RepairVddDriver;'
    $verify = Get-Routine $Text 'procedure VerifyVddDriver;'
    $kept = [regex]::Match($Text, "(?m)^\s*VddKeptPath = '([^']+)';")
    if (!$kept.Success -or $kept.Groups[1].Value -notlike '{tmp}\*' -or
        $repair -notmatch "vdd-driver-repair\.ps1'\) \+ '`" -KeptPath `"' \+ ExpandConstant\(VddKeptPath\)" -or
        $verify -notmatch "vdd-driver-verify\.ps1'\) \+ '`" -KeptPath `"' \+ ExpandConstant\(VddKeptPath\)") {
        $failures += 'Setup does not check the device the repair step kept'
    }
    if ($repair -notmatch "10: Message := 'Another app installed" -or
        $repair -notmatch 'FailVddStep\(Message\);' -or $repair -notmatch '(?s)if ExitCode = 12 then begin\s*Log\([^;]*\);\s*exit;\s*end;' -or
        $repair -notmatch '13: Message := VddNotBoundMessage;' -or $verify -notmatch 'FailVddStep\(VddNotBoundMessage\);' -or
        $Text -notmatch "(?m)^\s*VddNotBoundMessage = '[^']*approve its publisher prompt[^']*';") {
        $failures += 'Setup does not report each repair failure, or fails when extra devices are kept'
    }
    $failures
}

try {
    # Between streams the device is off with code 22; running is fine too. The kept device is
    # named, replacing what an earlier run left.
    foreach ($problem in 22, 0) {
        Reset-Fixture; Add-Vdd 'oem33.inf' $problem | Out-Null
        Expect "working device, code $problem" 0 '' $d1
    }

    # Beside a working device, devices without a driver go: no class, no package from the
    # store, or no class even with one.
    Reset-Fixture; $orphan = Add-Vdd $null 0; $good = Add-Vdd 'oem33.inf' 0
    Expect 'working beside a classless device' 0 (Removes $orphan) $good { Only $good }
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 22; $bare = Add-Vdd $null 28 'Display'
    Expect 'working beside a device with no package' 0 (Removes $bare) $good { Only $good }
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 22; $odd = Add-Vdd 'oem33.inf' 0 ''
    Expect 'working beside a classless device with a package' 0 (Removes $odd) $good { Only $good }
    # And devices with a driver error, even while another runs.
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 0; $bad = Add-Vdd 'oem33.inf' 43
    Expect 'working beside a driver error' 0 (Removes $bad) $good { Only $good }
    # And a device Windows lists but no longer has present.
    Reset-Fixture; $good = Add-Vdd 'oem33.inf' 22; $gone = Add-Vdd 'oem33.inf' 22; ($global:EMRepair.Devices | Where-Object InstanceId -eq $gone).Present = $false
    Expect 'working beside a device not present' 0 (Removes $gone) $good { Only $good }

    # Two working devices make two monitors, which Windows clones (#302). The app turns its
    # devices off when it quits, so on the PCs that have two both are off: the lowest stays.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'three devices off' 0 (Removes $d2, $d3) $d1 { Only $d1 }
    Rerun; Expect 'three devices off, rerun' 0 '' $d1 { Only $d1 }
    # A device runs during Setup, which an app other than this one started: nothing working is
    # removed, the running one is named, and Setup is told with its own exit code.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'device off beside one running' 12 '' $d2 { @(Working).Count -eq 2 }
    Reset-Fixture; Add-Vdd 'oem33.inf' 0 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'two running' 12 '' $d1 { @(Working).Count -eq 2 }
    # The broken ones still go beside them.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'running, off and classless' 12 (Removes $d3) $d2 { @(Get-Vdd).Count -eq 2 }

    # Each extra is tried, and one that stays fails the run with the working device kept. The
    # next run finds it again and removes it.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    $global:EMRepair.Sticky = @($d2)
    Expect 'extra device not removed' 1 (Removes $d2, $d3) $d1 { @(Get-Vdd).Count -eq 2 }
    Rerun; Expect 'extra device not removed, retried' 0 (Removes $d2) $d1 { Only $d1 }
    Rerun; Expect 'extra device not removed, done' 0 '' $d1 { Only $d1 }
    # A removal that leaves the device registered but not present is not a removal, and the
    # next run, which still lists it, removes it.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.Phantom = @($d2)
    Expect 'extra device still registered' 1 (Removes $d2) $d1 { @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    Rerun; Expect 'extra device still registered, retried' 0 (Removes $d2) $d1 { Only $d1 }
    # Nor is a PnP query that fails after it.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.FailQueryAfterRemove = $true
    Expect 'device query fails after a removal' 1 (Removes $d2) $d1
    Rerun; Expect 'device query fails after a removal, rerun' 0 '' $d1 { Only $d1 }

    # Devices change between choosing what to remove and removing it, so each is read again
    # first.
    # One that starts while another is removed stays.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnRemove = @{$d2 = { Set-Vdd $d3 Problem 0 }}
    Expect 'device starts during a removal' 12 (Removes $d2) $d3 { @(Working).Count -eq 2 }
    # Once any device runs, the devices still to go that are off stay.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnRemove = @{$d2 = { Set-Vdd $d1 Problem 0 }}
    Expect 'kept device starts during a removal' 12 (Removes $d2) $d1 { @(Working).Count -eq 2 }
    # The package check reads files: a device that starts during it is read again before the
    # removal, stays, and is the one kept.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnPackageCheck = { param($id) if ($id -eq $d2) { Set-Vdd $d2 Problem 0 } }
    Expect 'device starts during its package check' 12 '' $d2 { @(Working).Count -eq 2 }
    # A device without a driver that Windows binds, and that starts, before its last read stays.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    $global:EMRepair.OnRunningCheck = { param($id) Set-Vdd $d2 Inf 'oem33.inf'; Set-Vdd $d2 Class 'Display' }
    Expect 'device without a driver bound and started before its last read' 12 '' $d2 { @(Working).Count -eq 2 }
    # One that is still off at its last read goes, as before.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnPackageCheck = { param($id) }
    Expect 'device still off after its package check' 0 (Removes $d2) $d1 { Only $d1 }
    # One that goes meanwhile is skipped.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnRemove = @{$d2 = { $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object InstanceId -ne $d3) }}
    Expect 'device goes during a removal' 0 (Removes $d2) $d1 { Only $d1 }
    # A working device that is off goes only when bound to this install's own package, which
    # Windows publishes as an exact copy of the vendor's MttVDD.inf.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem77.inf' 22 | Out-Null
    Expect 'device off, bound to another package' 12 '' $d1 { @(Working).Count -eq 2 }
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Remove-Item $inf
    Expect 'package cannot be compared' 12 '' $d1 { @(Working).Count -eq 2 }
    # A broken device goes whatever its package.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem77.inf' 43 | Out-Null
    Expect 'broken device bound to another package' 0 (Removes $d2) $d1 { Only $d1 }
    # A removal leaves the device registered without its hardware ids: it is looked up by
    # instance id, so that is not a removal either.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.Stripped = @($d2)
    Expect 'extra device still registered without hardware ids' 1 (Removes $d2) $d1 { @($global:EMRepair.Devices | Where-Object InstanceId -eq $d2).Count -eq 1 }

    # A driver another app installed is never changed, extra devices included: one works, so
    # Setup goes on and checks that one.
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'no ownership marker' 10 '' '' { @(Get-Vdd).Count -eq 1 }
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not owned, extra devices' 0 '' $d1 { @(Get-Vdd).Count -eq 3 }
    Reset-Fixture; [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n24.12.24")
    Expect 'vendor install changed since Setup recorded it' 10 '' ''
    # Nor is one another app added without the vendor's setup, or with it after Setup's own install.
    Reset-Fixture; $global:EMRepair.Registration = $null; Add-Vdd 'oem77.inf' 43 | Out-Null
    Expect 'not registered, driver error' 10 '' '' { @(Get-Vdd).Count -eq 1 }
    Reset-Fixture; $global:EMRepair.Registration = $null; Remove-Item $marker; Add-Vdd 'oem77.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not registered, working' 0 '' $d1 { @(Get-Vdd).Count -eq 2 }
    Reset-Fixture; [IO.File]::WriteAllText($marker, 'EternalMonitor')
    Expect 'own install, then a vendor install' 10 '' ''

    # None works and the package is gone from the driver store: staging binds it in place. Windows
    # asks about a package it doesn't have, so that is Setup's own, which the update keeps.
    Reset-Fixture; Remove-Item "$store\oem33.inf"; Add-Vdd $null 28 | Out-Null
    Expect 'device without a driver, package missing' 0 $stageNew $d1 { Only $d1 }
    foreach ($device in Working) { $device.Problem = 22 }
    Rerun; Expect 'device without a driver, package missing, then the update' 0 '' '*' { Only $d1 } @{Update=$true}
    # Two such devices, as after the package of a PC with EternalMonitor's device and another
    # one was deleted: both are bound and run, nothing is removed, and the next Setup, with
    # both off, keeps one.
    Reset-Fixture; Remove-Item "$store\oem33.inf"; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 | Out-Null
    Expect 'two devices without a driver, package missing' 12 $stageNew $d1 { @(Working).Count -eq 2 }
    foreach ($device in Working) { $device.Problem = 22 }
    Rerun; Expect 'two devices without a driver, next Setup' 0 (Removes $d2) $d1 { Only $d1 }
    # The package is staged but Windows binds it to no device, as when its publisher prompt
    # is not approved: the new device is removed, and Setup is told with its own exit code.
    Reset-Fixture; $global:EMRepair.BindsNothing = $true
    Expect 'package bound to no device' 13 "$stage, add, $stage, $(Removes $d1)" '' { @(Get-Vdd).Count -eq 0 }
    # Removed in Device Manager, with or without its package.
    Reset-Fixture; Expect 'missing device' 0 "$stage, add, $stage" $d1 { Only $d1 }
    Reset-Fixture; Remove-Item "$store\oem33.inf"
    Expect 'missing device and package' 0 "$stageNew, add, $stageNew" $d1 { Only $d1 }
    # Every device has a driver error: a new device replaces them once it works, and is chosen by
    # the same rule.
    Reset-Fixture; Add-Vdd 'oem33.inf' 43 | Out-Null; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'every device has a driver error' 0 "$stage, add, $stage, $(Removes $d1, $d2)" $d3 { Only $d3 }
    # The replacement fails too: only the device this run added is removed.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false
    Expect 'replacement fails' 1 "$stage, add, $stage, $(Removes $d2)" '' {
        @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].InstanceId -eq $old -and @(Get-Vdd)[0].Problem -eq 43 }
    # Windows reports removing a broken device that stays: not a success, and the next run
    # keeps the replacement and removes it.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.Sticky = @($old)
    Expect 'broken device not removed' 1 "$stage, add, $stage, $(Removes $old)" $d2 {
        @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    Rerun; Expect 'broken device not removed, retried' 0 (Removes $old) $d2 { Only $d2 }
    # The same when undoing a replacement that did not start.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false; $global:EMRepair.Sticky = @($d2)
    Expect 'failed replacement not removed' 1 "$stage, add, $stage, $(Removes $d2)" ''
    # Windows rejects the package: nothing else happens.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 52; $global:EMRepair.StageExit = 5
    Expect 'package rejected' 1 $stage '' { @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].Problem -eq 52 }
    # A restart-required result still counts once the device works.
    Reset-Fixture; $global:EMRepair.StageExit = 3010
    Expect 'restart required' 0 "$stage, add, $stage" $d1
    # A rerun after a repair changes nothing.
    $global:EMRepair.Calls = @(); $global:EMRepair.StageExit = 0
    Expect 'rerun' 0 '' $d1

    # A PC without the driver: nothing registered, no device bound. Setup adds its own package and
    # one device, records the install, and leaves the driver's default settings.
    function New-Pc { Reset-Fixture; $global:EMRepair.Registration = $null; Remove-Item $marker, "$store\oem33.inf" }
    function Recorded { (Test-Path $marker) -and [IO.File]::ReadAllText($marker) -eq 'EternalMonitor' }
    function Clean { !(Test-Path $marker) -and !(Test-Path "$root\settings") -and (Stored) -eq 'False False' }
    New-Pc; Expect 'new PC' 0 "$stageNew, add, $stageNew" $d1 { (Only $d1) -and (Recorded) -and (Test-Path $settings) }
    foreach ($device in Working) { $device.Problem = 22 }
    Rerun; Expect 'new PC, the update after it' 0 '' '*' { Only $d1 } @{Update=$true}
    Rerun; Expect 'new PC, next Setup' 0 '' $d1 { Only $d1 }
    # Its device is repaired and its extra ones go like any this app installed.
    $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object InstanceId -ne $d1)
    Rerun; Expect 'own install, device removed' 0 "$stageNew, add, $stageNew" $d2 { Only $d2 }
    foreach ($device in Working) { $device.Problem = 22 }; Add-Vdd 'oem50.inf' 22 | Out-Null
    Rerun; Expect 'own install, two devices off' 0 (Removes $d3) $d2 { Only $d2 }
    # A record of a vendor install that is gone since is replaced, and settings there stay.
    New-Pc; [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n25.05.03"); New-Item -ItemType Directory "$root\settings" -Force | Out-Null; [IO.File]::WriteAllText($settings, 'mine')
    Expect 'vendor install removed by the user' 0 "$stageNew, add, $stageNew" $d1 { (Recorded) -and [IO.File]::ReadAllText($settings) -eq 'mine' }
    # Devices without a driver go first, whoever added them, so the package binds only the new one.
    # One that stays is bound too, and the conflict is reported.
    New-Pc; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 'Display' | Out-Null
    Expect 'new PC, devices without a driver' 0 "$(Removes $d1, $d2), $stageNew, add, $stageNew" $d3 { Only $d3 }
    New-Pc; Add-Vdd $null 0 | Out-Null; $global:EMRepair.Sticky = @($d1)
    Expect 'new PC, device without a driver stays' 0 "$(Removes $d1), $stageNew" $d1 { (Only $d1) -and (Recorded) }
    # A failure leaves the PC as it was: the publisher prompt refused, no way to ask, any other
    # refusal, nothing bound, or a device that does not start.
    foreach ($code in 0xE0000242, 0xE0000243, 1223) {
        New-Pc; $global:EMRepair.StageExit = $code
        Expect "new PC, publisher not approved $code" 13 $stageNew '' { (Clean) -and !(Get-Vdd) }
    }
    New-Pc; $global:EMRepair.StageExit = 5
    Expect 'new PC, package rejected' 1 $stageNew '' { (Clean) -and !(Get-Vdd) }
    # A settings file that was there before stays through the undo too.
    New-Pc; New-Item -ItemType Directory "$root\settings" -Force | Out-Null; [IO.File]::WriteAllText($settings, 'mine'); $global:EMRepair.StageExit = 5
    Expect 'new PC, package rejected, settings kept' 1 $stageNew '' { [IO.File]::ReadAllText($settings) -eq 'mine' -and !(Test-Path $marker) }
    Remove-Item $settings; Remove-Item "$root\settings"
    New-Pc; $global:EMRepair.BindsNothing = $true
    Expect 'new PC, package bound to no device' 13 "$stageNew, add, $stageNew, $(Removes $d1), $undo" '' { (Clean) -and !(Get-Vdd) }
    New-Pc; $global:EMRepair.NewStarts = $false
    Expect 'new PC, driver does not start' 1 "$stageNew, add, $stageNew, $(Removes $d1), $undo" '' { (Clean) -and !(Get-Vdd) }

    # The update: a device that is off on the vendor's package this install registered moves to
    # Setup's, starts once on it and is off again.
    $update = @{Update=$true}
    function On([string]$Inf, [int]$Problem = 22) { $device = @(Get-Vdd)[0]; @(Get-Vdd).Count -eq 1 -and $device.Inf -eq $Inf -and $device.Problem -eq $Problem }
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'update' 0 "$stageNew, on, off" '*' { (On 'oem50.inf') -and (Stored) -eq 'True True' } $update
    Rerun; Expect 'update, next Setup' 0 '' '*' { On 'oem50.inf' } $update
    # Windows refuses the package, binds nothing, or the device does not start or cannot be turned
    # on: the vendor's package is back, off, and Setup goes on.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.StageExit = 0xE0000242
    Expect 'update, publisher not approved' 0 $stageNew '*' { (On 'oem33.inf') -and (Stored) -eq 'True False' } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.BindsNothing = $true
    Expect 'update, package not bound' 0 "$stageNew, $undo" '*' { (On 'oem33.inf') -and (Stored) -eq 'True False' } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.NewStarts = $false
    Expect 'update, device does not start' 0 "$stageNew, on, off, $undo" '*' { (On 'oem33.inf') -and (Stored) -eq 'True False' } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.EnableThrows = $true
    Expect 'update, device cannot be turned on' 0 "$stageNew, on, off, $undo" '*' { On 'oem33.inf' } $update
    # The new package cannot be deleted, so the previous driver is not back: that is an error.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMRepair.NewStarts = $false; $global:EMRepair.DeleteExit = 5
    Expect 'update, previous driver not back' 1 "$stageNew, on, off, $undo, $stage" '*' { On 'oem50.inf' } $update
    # Left alone: a device that runs, none, two, a broken one, another package, another app's.
    Reset-Fixture; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'update, display on' 0 '' '*' { On 'oem33.inf' 0 } $update
    Reset-Fixture; Expect 'update, no device' 0 '' '*' { !(Get-Vdd) } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'update, two devices' 0 '' '*' { @(Working).Count -eq 2 } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'update, driver error' 0 '' '*' { On 'oem33.inf' 43 } $update
    Reset-Fixture; Add-Vdd 'oem77.inf' 22 | Out-Null
    Expect 'update, another package' 0 '' '*' { On 'oem77.inf' } $update
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Remove-Item $marker
    Expect 'update, not owned' 0 '' '*' { On 'oem33.inf' } $update

    $failures += @(Get-SetupFailures $iss)
    # Each broken copy of Setup must fail.
    $broken = [ordered]@{
        'vendor setup back' = $iss.Replace('; Check the screens after the display steps', "Filename: `"{app}\driver\vdd-setup-x64.exe`"`r`n; Check the screens after the display steps")
        'no update' = [regex]::Replace($iss, "(?m)^    RunVddTaskStep\('vdd-driver-repair\.ps1', '-Update'.*\r?\n", '')
        'shared functions not shipped' = [regex]::Replace($iss, '(?m)^Source: "scripts\\vdd-device\.ps1".*\r?\n', '')
        'kept device not passed' = $iss.Replace("vdd-driver-verify.ps1') + '`" -KeptPath `"' + ExpandConstant(VddKeptPath) + '`"'", "vdd-driver-verify.ps1') + '`"'")
        'kept path outside the temp folder' = $iss.Replace("VddKeptPath = '{tmp}\vdd-kept.txt';", "VddKeptPath = '{app}\vdd-kept.txt';")
        'kept extras fail Setup' = $iss.Replace('if ExitCode = 12 then begin', 'if ExitCode = 14 then begin')
        'unbound package gets the repair message' = $iss.Replace('    13: Message := VddNotBoundMessage;', '')
    }
    foreach ($case in $broken.Keys) {
        if ($broken[$case] -ceq $iss) { $failures += "The '$case' copy is the real Setup; update this test" }
        elseif (!@(Get-SetupFailures $broken[$case])) { $failures += "The Setup checks pass a broken copy: $case" }
    }
    if ($failures) { throw "Repair checks failed:`n  " + ($failures -join "`n  ") }
    Write-Output "PASS: devices kept and removed, changes during a removal, another app's driver, repairs, new PC, own install, each failed install undone, update, each failed update put back, update left alone, Setup wiring; $($broken.Count) broken Setup copies rejected"
} finally {
    $env:windir = $windir
    Remove-Item $root -Recurse -Force
    Remove-Item function:global:pnputil.exe -ErrorAction SilentlyContinue
    Remove-Variable EMRepair -Scope Global -ErrorAction SilentlyContinue
    $global:LASTEXITCODE = 0
}
