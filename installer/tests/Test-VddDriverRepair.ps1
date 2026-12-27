# Pure script checks for the Setup step that repairs a Virtual Display Driver EternalMonitor
# installed and removes extra devices, and for its wiring in Setup. PnP, the registry, the Windows
# build, pnputil and the vendor's nefconw are replaced in this process, and the script runs from a
# scratch copy; nothing is installed or removed.
param([string]$RepairPath, [string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($RepairPath) { $RepairPath } else { Join-Path $PSScriptRoot '..\scripts\vdd-driver-repair.ps1' }
$iss = Get-Content -Raw $(if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' })
$root = Join-Path $env:TEMP ('em-driver-repair-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force "$root\scripts", "$root\driver", "$root\vendor", "$root\windows\INF" | Out-Null
# Published INFs are read from %windir%\INF, here a scratch folder: oem33 and oem40 are copies
# of the vendor's MttVDD.inf, oem77 is another app's.
$windir = $env:windir
$env:windir = "$root\windows"
foreach ($name in 'oem33', 'oem40') { [IO.File]::WriteAllText("$root\windows\INF\$name.inf", 'MttVDD 25.05.03') }
[IO.File]::WriteAllText("$root\windows\INF\oem77.inf", 'another package')
$script = "$root\scripts\vdd-driver-repair.ps1"
Copy-Item $source $script
$vendor = "$root\vendor"
$nefcon = "$vendor\nefconw.exe"
$inf = "$vendor\MttVDD.inf"
$marker = "$root\driver\installed-by-eternalmonitor.txt"
$keptFile = "$root\kept.txt"

function Reset-Fixture {
    [IO.File]::WriteAllText($nefcon, 'test fixture; never executed')
    [IO.File]::WriteAllText($inf, 'MttVDD 25.05.03')
    [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n25.05.03")
    [IO.File]::WriteAllText($keptFile, 'left by an earlier run')
    $global:EMRepair = @{
        Registration = [pscustomobject]@{InstallLocation=$vendor; DisplayVersion='25.05.03'}
        Calls = @(); Next = 1
        # The driver package in the Windows driver store, which binds to new devices.
        InStore = $true; StageExit = 0
        # Whether a device the package binds to then starts.
        NewStarts = $true
        # Devices pnputil reports removing that stay (259 or a pending restart), devices it
        # reports removing that stay registered but no longer present, and a PnP query that
        # fails once, right after a removal.
        Sticky = @(); Phantom = @(); FailQueryAfterRemove = $false; QueryFails = $false
        # Devices pnputil reports removing that stay registered without their hardware ids.
        Stripped = @()
        # Whether staging binds the package to any device.
        BindsNothing = $false
        # Device changes made during the build check, and during the removal of a device.
        OnBuildCheck = $null; OnRemove = @{}
        # Device changes made while the script checks a device's package, or reads whether any
        # device runs just before a removal; each gets the instance id whose driver is read.
        OnPackageCheck = $null; OnRunningCheck = $null
        Build = '22631'
        Devices = @([pscustomobject]@{InstanceId='PCI\GPU';HardwareID=@('PCI\GPU');Class='Display';Inf='oem1.inf';Problem=0;Present=$true})
    }
}
# A device without a driver has no class once its package is gone from the driver store
# (Windows reports it as Unknown), and one nefconw just added is a Display device with none.
function Add-Vdd([string]$Inf, [int]$Problem, [string]$Class = $(if ($Inf) { 'Display' } else { '' })) {
    $id = 'ROOT\DISPLAY\{0:D4}' -f ($global:EMRepair.Next++)
    $global:EMRepair.Devices += [pscustomobject]@{InstanceId=$id;HardwareID=@('Root\MttVDD');Class=$Class;Inf=$(if ($Inf) { $Inf } else { $null });Problem=$Problem;Present=$true}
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
function Get-CimInstance {
    [CmdletBinding()] param([string]$ClassName)
    if ($ClassName -ne 'Win32_OperatingSystem') { throw "Unexpected CIM class $ClassName" }
    if ($global:EMRepair.OnBuildCheck) { & $global:EMRepair.OnBuildCheck }
    [pscustomobject]@{BuildNumber=$global:EMRepair.Build}
}
function Set-Vdd([string]$Id, [string]$Property, $Value) { ($global:EMRepair.Devices | Where-Object InstanceId -eq $Id).$Property = $Value }
# Binds the staged package to every device without a driver, as Windows does; they start.
function Bind-Driverless {
    if ($global:EMRepair.BindsNothing) { return }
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
            $global:LASTEXITCODE = 0
            if ($global:EMRepair.OnRemove[$id]) { & $global:EMRepair.OnRemove[$id] }
            if ($global:EMRepair.Sticky -contains $id) { $global:LASTEXITCODE = 259 }
            elseif ($global:EMRepair.Stripped -contains $id) { Set-Vdd $id HardwareID @() }
            elseif ($global:EMRepair.Phantom -contains $id) { ($global:EMRepair.Devices | Where-Object { $_.InstanceId -eq $id }).Present = $false }
            else { $global:EMRepair.Devices = @($global:EMRepair.Devices | Where-Object { $_.InstanceId -ne $id }) }
            if ($global:EMRepair.FailQueryAfterRemove) { $global:EMRepair.QueryFails = $true }
        }
        default { throw "Unexpected pnputil $verb" }
    }
}
# nefconw 1.10.0, as the repair step calls it.
function Start-Process {
    [CmdletBinding()] param([string]$FilePath,[string]$ArgumentList,[switch]$Wait,[switch]$PassThru,[string]$WindowStyle)
    if ($FilePath -ne $nefcon -or !$Wait -or !$PassThru) { throw "Unexpected process $FilePath" }
    $verb = $ArgumentList.Split(' ')[0]
    $global:EMRepair.Calls += "nefconw $verb"
    if ($verb -ne '--create-device-node' -or $ArgumentList -notmatch '--hardware-id Root\\MttVDD --class-name Display --class-guid 4D36E968') {
        throw "Unexpected nefconw $ArgumentList"
    }
    Add-Vdd $null 28 'Display' | Out-Null
    [pscustomobject]@{ExitCode=0}
}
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
function Removes([string[]]$Ids) { ($Ids | ForEach-Object { "pnputil /remove-device $_" }) -join ', ' }
$stage = 'pnputil /add-driver'
$d1 = 'ROOT\DISPLAY\0001'; $d2 = 'ROOT\DISPLAY\0002'; $d3 = 'ROOT\DISPLAY\0003'; $d4 = 'ROOT\DISPLAY\0004'

# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}
# Setup ships the step, removes devices without a driver before the vendor setup without ever
# failing on it, writes the marker without checking the driver, repairs before the tasks disable
# the device, also when the existing driver is preserved, checks only the device the repair kept,
# names each outcome, and goes on when extra devices are kept.
function Get-SetupFailures([string]$Text) {
    $failures = @()
    if ($Text -notmatch 'Source: "scripts\\vdd-driver-repair\.ps1"; DestDir: "\{app\}\\scripts"') { $failures += 'Setup does not install the repair script' }
    $vendor = ($Text -split "\r?\n") | Where-Object { $_ -match '^Filename: "\{app\}\\driver\\vdd-setup-x64\.exe"' }
    $clear = Get-Routine $Text 'procedure RemoveDriverlessVddDevices;'
    if (@($vendor).Count -ne 1 -or $vendor -notmatch 'BeforeInstall: RemoveDriverlessVddDevices;' -or $vendor -notmatch 'Check: NeedsVddInstall;' -or
        $clear -notmatch "RunVddTaskStep\('vdd-driver-repair\.ps1', '-RemoveDriverless'" -or $clear -match 'FailVddStep|RaiseException|VddInstallFailed') {
        $failures += 'Setup does not remove devices without a driver before the vendor setup, or fails on it'
    }
    $own = Get-Routine $Text 'procedure RecordVddOwnership;'
    if ($own -notmatch 'installed-by-eternalmonitor\.txt' -or $own -match 'VerifyVddDriver|RepairVddDriver') {
        $failures += 'Setup checks the driver before the repair step'
    }
    $tasks = ($Text -split "\r?\n") | Where-Object { $_ -match 'vdd-tasks-setup\.ps1' -and $_ -match '^Filename:' }
    $prepare = Get-Routine $Text 'procedure PrepareVddTasks;'
    if ($tasks -notmatch 'BeforeInstall: PrepareVddTasks' -or $tasks -match 'Check: NeedsVddInstall' -or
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
    # Each message is the name of a text on Setup's last page.
    $says = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot '..\texts.iss')
    if ($repair -notmatch "10: Message := 'ProblemOtherApp';" -or $says -notmatch "(?m)^ProblemOtherApp_english=Another app's " -or
        $repair -notmatch "11: Message := 'ProblemFilesMissing';" -or $says -notmatch '(?m)^ProblemFilesMissing_english=Parts of the second screen are missing\. ' -or
        $repair -notmatch "else\s+Message := 'ProblemRestart';" -or $says -notmatch '(?m)^ProblemRestart_english=Restart your PC, ' -or
        $repair -notmatch 'FailVddStep\(Message\);' -or $repair -notmatch '(?s)if ExitCode = 12 then begin\s*Log\([^;]*\);\s*exit;\s*end;' -or
        $repair -notmatch '13: Message := VddNotBoundMessage;' -or $verify -notmatch 'FailVddStep\(VddNotBoundMessage\);' -or
        $Text -notmatch "(?m)^\s*VddNotBoundMessage = 'ProblemNotAllowed';" -or $says -notmatch '(?m)^ProblemNotAllowed_english=[^\n]*choose Install when Windows asks\.') {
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
    # first. One that starts during the build check stays, and is the one kept.
    Reset-Fixture; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMRepair.OnBuildCheck = { Set-Vdd $d2 Problem 0 }
    Expect 'device starts during the build check' 12 '' $d2 { @(Working).Count -eq 2 }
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
    $global:EMRepair.OnRunningCheck = { param($id) Set-Vdd $d2 Inf 'oem40.inf'; Set-Vdd $d2 Class 'Display' }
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

    # Windows 10 before build 19041 has no pnputil /remove-device: nothing is removed, and
    # Setup goes on. Nor is a broken device replaced, which would need removing it.
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'old build, two devices off' 12 '' $d1 { @(Working).Count -eq 2 }
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'old build, classless device' 12 '' $d1 { @(Get-Vdd).Count -eq 2 }
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'old build, driver error' 1 $stage '' { @(Get-Vdd).Count -eq 1 }

    # A driver another app installed is never changed, extra devices included: one works, so
    # Setup goes on and checks that one.
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'no ownership marker' 10 '' '' { @(Get-Vdd).Count -eq 1 }
    Reset-Fixture; Remove-Item $marker; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not owned, extra devices' 0 '' $d1 { @(Get-Vdd).Count -eq 3 }
    Reset-Fixture; [IO.File]::WriteAllText($marker, "$vendor\unins000.exe`r`n24.12.24")
    Expect 'vendor install changed since Setup recorded it' 10 '' ''
    Reset-Fixture; $global:EMRepair.Registration = $null
    Expect 'no vendor registration' 10 '' ''
    Reset-Fixture; Remove-Item $nefcon
    Expect 'vendor files missing' 11 '' ''

    # None works and the package is gone from the driver store: staging binds it in place.
    Reset-Fixture; $global:EMRepair.InStore = $false; Add-Vdd $null 28 | Out-Null
    Expect 'device without a driver, package missing' 0 $stage $d1 { Only $d1 }
    # Two such devices, as after the package of a PC with EternalMonitor's device and another
    # one was deleted: both are bound and run, nothing is removed, and the next Setup, with
    # both off, keeps one.
    Reset-Fixture; $global:EMRepair.InStore = $false; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 | Out-Null
    Expect 'two devices without a driver, package missing' 12 $stage $d1 { @(Working).Count -eq 2 }
    foreach ($device in Working) { $device.Problem = 22 }
    Rerun; Expect 'two devices without a driver, next Setup' 0 (Removes $d2) $d1 { Only $d1 }
    # The package is staged but Windows binds it to no device, as when its publisher prompt
    # is not approved: the new device is removed, and Setup is told with its own exit code.
    Reset-Fixture; $global:EMRepair.BindsNothing = $true
    Expect 'package bound to no device' 13 "$stage, nefconw --create-device-node, $stage, $(Removes $d1)" '' { @(Get-Vdd).Count -eq 0 }
    Reset-Fixture; $global:EMRepair.BindsNothing = $true; $global:EMRepair.Build = '18363'; Add-Vdd $null 28 'Display' | Out-Null
    Expect 'package bound to no device, old build' 13 $stage '' { @(Get-Vdd).Count -eq 1 }
    # Removed in Device Manager, with or without its package.
    foreach ($inStore in $true, $false) {
        Reset-Fixture; $global:EMRepair.InStore = $inStore
        Expect "missing device, package in store=$inStore" 0 "$stage, nefconw --create-device-node, $stage" $d1 { Only $d1 }
    }
    # Every device has a driver error, as after a fresh install whose driver does not start
    # on the device the vendor setup added: a new device replaces them once it works, and is
    # chosen by the same rule.
    Reset-Fixture; Add-Vdd 'oem33.inf' 43 | Out-Null; Add-Vdd 'oem33.inf' 43 | Out-Null
    Expect 'every device has a driver error' 0 "$stage, nefconw --create-device-node, $stage, $(Removes $d1, $d2)" $d3 { Only $d3 }
    # The replacement fails too: only the device this run added is removed.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false
    Expect 'replacement fails' 1 "$stage, nefconw --create-device-node, $stage, $(Removes $d2)" '' {
        @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].InstanceId -eq $old -and @(Get-Vdd)[0].Problem -eq 43 }
    # pnputil reports removing a broken device that stays: not a success, and the next run
    # keeps the replacement and removes it.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.Sticky = @($old)
    Expect 'broken device not removed' 1 "$stage, nefconw --create-device-node, $stage, $(Removes $old)" $d2 {
        @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    Rerun; Expect 'broken device not removed, retried' 0 (Removes $old) $d2 { Only $d2 }
    # The same when undoing a replacement that did not start.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 43; $global:EMRepair.NewStarts = $false; $global:EMRepair.Sticky = @($d2)
    Expect 'failed replacement not removed' 1 "$stage, nefconw --create-device-node, $stage, $(Removes $d2)" ''
    # Windows rejects the package: nothing else happens.
    Reset-Fixture; $old = Add-Vdd 'oem33.inf' 52; $global:EMRepair.StageExit = 5
    Expect 'package rejected' 1 $stage '' { @(Get-Vdd).Count -eq 1 -and @(Get-Vdd)[0].Problem -eq 52 }
    # A restart-required result still counts once the device works.
    Reset-Fixture; $global:EMRepair.StageExit = 3010
    Expect 'restart required' 0 "$stage, nefconw --create-device-node, $stage" $d1
    # A rerun after a repair changes nothing.
    $global:EMRepair.Calls = @(); $global:EMRepair.StageExit = 0
    Expect 'rerun' 0 '' $d1

    # Before the vendor setup, with no vendor install registered: every device without a driver
    # goes, whoever added it, and a working one stays.
    $clear = @{RemoveDriverless=$true}
    Reset-Fixture; $global:EMRepair.Registration = $null; Remove-Item $marker
    $other = Add-Vdd 'oem33.inf' 22; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 'Display' | Out-Null; Add-Vdd 'oem33.inf' 0 '' | Out-Null
    Expect 'before the vendor setup' 0 (Removes $d2, $d3, $d4) '*' { Only $other } $clear
    Rerun; Expect 'before the vendor setup, nothing left' 0 '' '*' { Only $other } $clear
    Reset-Fixture; $global:EMRepair.Registration = $null; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 0 | Out-Null; $global:EMRepair.Sticky = @($d1)
    Expect 'before the vendor setup, removal fails' 1 (Removes $d1, $d2) '*' { @(Get-Vdd).Count -eq 1 } $clear
    Reset-Fixture; $global:EMRepair.Build = '18363'; Add-Vdd $null 0 | Out-Null
    Expect 'before the vendor setup, old build' 12 '' '*' { @(Get-Vdd).Count -eq 1 } $clear
    # A device bound after it was listed stays.
    Reset-Fixture; $global:EMRepair.Registration = $null; Add-Vdd $null 0 | Out-Null
    $global:EMRepair.OnBuildCheck = { Set-Vdd $d1 Inf 'oem33.inf'; Set-Vdd $d1 Class 'Display' }
    Expect 'before the vendor setup, device bound meanwhile' 0 '' '*' { Only $d1 } $clear
    # A fresh install after the package was deleted and the app uninstalled: the device left
    # without a driver goes, the vendor setup adds one and binds only that, and the repair
    # step finds it alone.
    Reset-Fixture; $global:EMRepair.InStore = $false; Add-Vdd $null 0 | Out-Null
    Expect 'fresh install, device without a driver' 0 (Removes $d1) '*' { @(Get-Vdd).Count -eq 0 } $clear
    Add-Vdd $null 28 'Display' | Out-Null; Bind-Driverless
    Rerun; Expect 'fresh install, repair' 0 '' $d2 { Only $d2 }

    $failures += @(Get-SetupFailures $iss)
    # Each broken copy of Setup must fail.
    $broken = [ordered]@{
        'devices without a driver kept' = $iss.Replace('BeforeInstall: RemoveDriverlessVddDevices; ', '')
        'their removal fails Setup' = [regex]::Replace($iss, "(?s)(procedure RemoveDriverlessVddDevices;.*?)\r?\nend;", "`$1`n  FailVddStep('x');`nend;")
        'check before the repair' = [regex]::Replace($iss, '(?s)(procedure RecordVddOwnership;.*?\nbegin\r?\n)', "`$1  VerifyVddDriver;`n")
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
    Write-Output "PASS: working, beside classless / no package / classless with package / driver error / not present, three off, off beside running, two running, broken beside running, removal not done / still registered / query failed then retried, started during the build check or a removal, kept device started during a removal, started during its package check, bound and started before its last read, still off after its package check, gone during a removal, another package, package not comparable, broken on another package, still registered without hardware ids, old build (off, classless, driver error), not owned, not owned with extras, changed, unregistered, files missing, no driver with package gone (one, two then next Setup), package bound to no device (new device, old build), missing device, every device broken, failed replacement, removal not done and retried, rejected package, restart, rerun, before the vendor setup (removed, nothing left, removal fails, old build, bound meanwhile), fresh install, Setup wiring; $($broken.Count) broken Setup copies rejected"
} finally {
    $env:windir = $windir
    Remove-Item $root -Recurse -Force
    Remove-Item function:global:pnputil.exe -ErrorAction SilentlyContinue
    Remove-Variable EMRepair -Scope Global -ErrorAction SilentlyContinue
    $global:LASTEXITCODE = 0
}
