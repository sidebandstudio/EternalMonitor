# Pure script checks for the Setup step that installs the Virtual Display Driver, repairs and
# updates one EternalMonitor installed and removes extra devices, for its wiring in Setup and for the
# deadline it runs under. The PC is a fake one (VddFakes.ps1): nothing is installed or removed.
# -ScriptsPath tests another version's scripts.
param([string]$ScriptsPath, [string]$IssPath)
$ErrorActionPreference = 'Stop'
if (!$ScriptsPath) { $ScriptsPath = Join-Path $PSScriptRoot '..\scripts' }
$iss = Get-Content -Raw $(if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' })
$root = Join-Path $env:TEMP ('em-driver-repair-test-' + [guid]::NewGuid().ToString('N'))
. (Join-Path $PSScriptRoot 'VddFakes.ps1')
New-Scratch $ScriptsPath
$windir = $env:windir
$env:windir = "$root\windows"
$keptFile = "$root\kept.txt"
$update = @{Update=$true}; $undo = @{Undo=$true}
$silentUpdate = @{Update=$true; Silent=$true}; $silent = @{Silent=$true; KeptPath=$keptFile}

$failures = @()
# Runs the repair as Setup does, with -KeptPath unless other arguments are given. $Kept is the
# id it must name, '' for none, or '*' to skip that check.
function Expect([string]$Case, $Code, [string]$Calls, [string]$Kept, [scriptblock]$State = { $true }, [hashtable]$Arguments = @{KeptPath=$keptFile}) {
    [IO.File]::WriteAllText($keptFile, 'left by an earlier run')
    $global:EMPC.Calls = @(); $global:LASTEXITCODE = 0
    $said = ''
    try { $said = Invoke-DriverStep $Arguments *>&1 | Out-String } catch { $global:LASTEXITCODE = "threw: $($_.Exception.Message)" }
    $actual = $LASTEXITCODE
    $ran = $global:EMPC.Calls -join ', '
    $named = if (Test-Path $keptFile) { [IO.File]::ReadAllText($keptFile) } else { '' }
    if ("$actual" -ne "$Code" -or ($Calls -ne '*' -and $ran -ne $Calls) -or ($Kept -ne '*' -and $named -ne $Kept) -or !(& $State)) {
        $script:failures += "$Case`: exit $actual (want $Code), ran [$ran] (want [$Calls]), kept '$named' (want '$Kept'), devices $(Show-Vdd), store $(Stored), record $(if (Test-Path $recordPath) { ([IO.File]::ReadAllText($recordPath) -replace '\s+', ' ') }), said $($said.Trim() -replace '\s+', ' ')"
    }
}
# The next Setup run, on the devices this one left.
function Rerun { $global:EMPC.Sticky = @(); $global:EMPC.Phantom = @(); $global:EMPC.FailQueryAfterRemove = $false; $global:EMPC.QueryFails = $false }
function Only([string]$Id) { @(Get-Vdd).Count -eq 1 -and (Working).InstanceId -eq $Id }
function Removes([string[]]$Ids) { ($Ids | ForEach-Object { "remove $_" }) -join ', ' }
# What Setup's task step does between the repair and the update.
function Turn-Off { foreach ($device in Working) { $device.Problem = 22 } }
# One device on this package, in this state.
function On([string]$Inf, [int]$Problem = 22) { $device = @(Get-Vdd)[0]; @(Get-Vdd).Count -eq 1 -and $device.Inf -eq $Inf -and $device.Problem -eq $Problem }
$old = 'oem33.inf'; $new = 'oem50.inf'
$bundledHash = (Get-FileHash $bundledFile).Hash
function Finished { $record = Saved; !$record.Step -and !$record.Refused -and !$record.Boot }
function Refused { $record = Saved; !$record.Step -and $record.Refused -eq $bundledHash }
function OwnInstall { (Test-Path $markerFile) -and [IO.File]::ReadAllText($markerFile) -eq 'EternalMonitor' }
# Nothing of a new install left.
function Nothing { !(Get-Vdd) -and !(Test-Path $markerFile) -and !(Test-Path "$root\settings") -and (Stored) -eq 'oem77' -and !(Saved).Step -and !(Saved).Devices -and !(Saved).Packages }

# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}
# Setup runs this timer even inside Windows' drag loop. Showing the
# publisher advice must not take the window out of the user's hand.
function Test-DriverWindow([string]$Text) {
    $frame = Get-Routine $Text 'procedure NextFrame(Window, Message, Id, Time: Longword);'
    $moves = Get-Routine $Text 'procedure LetItMove;'
    return ($frame -match '(?m)^\s*LetItMove;' -and
        $frame -match 'if not StaysHidden and \(GetCapture = 0\) then\s*MakeRoom;' -and
        $frame -match 'if PressNext and \(GetCapture = 0\) then begin' -and
        $moves -match 'GetLastActivePopup\(WizardForm\.Handle\) = WizardForm\.Handle\) then\s*EnableWindow\(WizardForm\.Handle, True\);')
}
# Setup ships the scripts, runs the driver ones with a deadline, installs or repairs the driver before
# the tasks disable the device, updates it after that and before the check, tells an in-app update from
# a run by hand, checks only the device the repair kept, names each outcome, and goes on when extra
# devices are kept.
function Get-SetupFailures([string]$Text) {
    $failures = @()
    foreach ($file in 'vdd-driver-repair', 'vdd-device', 'vdd-run') {
        if ($Text -notmatch "Source: `"scripts\\$file\.ps1`"; +DestDir: `"\{app\}\\scripts`"") { $failures += "Setup does not install $file.ps1" }
    }
    if ($Text -match '(?m)^Filename: "\{app\}\\driver\\') { $failures += 'Setup runs a driver setup of its own: Windows would ask about two packages' }
    $runner = Get-Routine $Text 'function RunVddScript(const Script, Args: String; Seconds: Integer): Integer;'
    if ($runner -notmatch "(?s)if not ExecAndLogOutput\([^;]*vdd-run\.ps1'\) \+\s*'`" -Seconds ' \+ IntToStr\(Seconds\) \+ ' -Script ' \+ Script[^;]*Result, @VddScriptSays\) then\s*Result := -1;" -or
        $Text -match "scripts\\(vdd-driver-\w+|vdd-toggle|vdd-tasks-remove)\.ps1'\)" -or
        @(($Text -split "\r?\n") | Where-Object { $_ -match '^Filename:.*(vdd-driver-\w+|vdd-tasks-remove)\.ps1' -and $_ -notmatch 'vdd-run\.ps1"" -Seconds \d+ -Script ' })) {
        $failures += 'Setup or Uninstall runs a driver script without a deadline'
    }
    $asks = [regex]::Match($Text, "(?m)^\s*VddAsksLine = '(.+)';").Groups[1].Value.Replace("''", "'")
    $adds = Get-Content -Raw (Join-Path $PSScriptRoot '..\scripts\vdd-driver-repair.ps1')
    if (!$asks -or $adds -notmatch ('Write-Host "' + [regex]::Escape($asks) + '"[^\n]*\n\s*pnputil\.exe /add-driver')) { $failures += "Setup's page does not hear when Windows may ask" }
    if ((Get-Routine $Text 'procedure VddScriptSays(const Line: String; const Error, FirstLine: Boolean);') -notmatch '(?s)if Line = VddAsksLine then begin.*WindowsAsksNow;\s*end;') { $failures += "Setup's window does not come forward when Windows may ask" }
    $prompt = [regex]::Match($Text, '(?m)^\s*VddPromptSeconds = (\d+);')
    if (!$prompt.Success -or [int]$prompt.Groups[1].Value -lt 180 -or [int]$prompt.Groups[1].Value -gt 600) { $failures += 'Setup leaves no time to read the prompt, or waits too long for it' }
    $finish = Get-Routine $Text 'procedure FinishVddTasks;'
    if ($finish -notmatch "(?s)'-Action disable'[^;]*;\s*if VddInstallFailed or VddNeedsRestart or VddRefusedBefore then\s*exit;\s*UpdateVddDriver;\s*(?:\{[^}]*\}\s*)*if VddNeedsRestart or VddUpdateFailed then\s*RunVddTaskStep\('vdd-toggle\.ps1', '-Action disable'[^;]*;\s*if not \(VddNeedsRestart or VddInstallFailed\) then\s*VerifyVddDriver;\s*end;") {
        $failures += 'Setup does not update the driver once the display is off, before the check, leave it off for a restart or after a failed update, or checks a driver that failed already'
    }
    $change = Get-Routine $Text 'procedure UpdateVddDriver;'
    if ($change -notmatch "RunVddDriverStep\('-Update', 'update'\);" -or
        $change -notmatch '(?s)VddNeedsRestart := ExitCode = 14;\s*VddUpdateFailed := \(ExitCode <> 0\) and \(ExitCode <> 13\) and not VddNeedsRestart;\s*if VddUpdateFailed then\s*FailVddStep\(') {
        $failures += 'Setup does not fail when the update leaves a driver that does not work'
    }
    if ((Get-Routine $Text 'function RunVddDriverStep(const Args, Asks: String): Integer;') -notmatch "(?s)Result := RunVddScript\('vdd-driver-repair\.ps1', VddSilentArgument \+ Args, VddStepSeconds\);\s*if Result = VddPackageFirst then begin\s*Result := RunVddScript\('vdd-driver-repair\.ps1', '-Package', VddPromptSeconds\);\s*WindowsAskedAll;.*?if Result = 0 then\s*Result := RunVddScript\('vdd-driver-repair\.ps1', VddSilentArgument \+ Args, VddStepSeconds\);\s*end;" -or
        $Text -notmatch '(?m)^\s*VddPackageFirst = 15;') { $failures += 'Only the step that adds the package has the time for the prompt, or it does not know an in-app update' }
    if ((Get-Routine $Text 'function VddSilentArgument: String;') -notmatch "(?s)if WizardSilent then\s*Result := '-Silent ';") { $failures += 'Setup does not tell an in-app update from a run by hand' }
    if ((Get-Routine $Text 'function NeedRestart: Boolean;') -notmatch 'Result := VddNeedsRestart;') { $failures += 'Setup does not offer the restart Windows needs' }
    $tasks = ($Text -split "\r?\n") | Where-Object { $_ -match 'vdd-tasks-setup\.ps1' -and $_ -match '^Filename:' }
    if ($tasks -notmatch 'BeforeInstall: RepairVddDriver;') { $failures += 'Setup does not repair a preserved driver before registering the tasks' }
    $repair = Get-Routine $Text 'procedure RepairVddDriver;'
    $verify = Get-Routine $Text 'procedure VerifyVddDriver;'
    $kept = [regex]::Match($Text, "(?m)^\s*VddKeptPath = '([^']+)';")
    if (!$kept.Success -or $kept.Groups[1].Value -notlike '{tmp}\*' -or
        (Get-Routine $Text 'function VddKeptArgument: String;') -notmatch "'-KeptPath `"' \+ ExpandConstant\(VddKeptPath\)" -or
        $repair -notmatch "RunVddDriverStep\(VddKeptArgument, 'driver'\);" -or
        $verify -notmatch "RunVddScript\('vdd-driver-verify\.ps1', VddKeptArgument, VddStepSeconds\)") {
        $failures += 'Setup does not check the device the repair step kept'
    }
    # Each message is the name of a text on Setup's last page.
    $says = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot '..\texts.iss')
    $window = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot '..\window.iss')
    if ($window -match 'ms-settings:appsfeatures|SettingsButton' -or $says -match '(?m)^ProblemOtherApp_\w+=.*Virtual Display Driver') {
        $failures += 'Setup tells users to remove a driver that may have no uninstaller'
    }
    if ($repair -notmatch "(?s)VddOtherAppUnavailable := ExitCode = 10;.*if not WizardSilent then\s*FailVddStep\('ProblemOtherApp'\);" -or $says -notmatch "(?m)^ProblemOtherApp_english=Another app's " -or
        $repair -notmatch "else\s+Message := 'ProblemRestart';" -or $says -notmatch '(?m)^ProblemRestart_english=Restart your PC, ' -or
        $repair -notmatch 'FailVddStep\(Message\);' -or $repair -notmatch '(?s)if ExitCode = 12 then begin\s*Log\([^;]*\);\s*exit;\s*end;' -or
        $repair -notmatch '(?s)VddNeedsRestart := ExitCode = 14;\s*VddRefusedBefore := ExitCode = 16;\s*if VddNeedsRestart or VddRefusedBefore then\s*exit;' -or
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
        Reset-PC; Add-Vdd 'oem33.inf' $problem | Out-Null
        Expect "working device, code $problem" 0 '' $d1
    }

    # Beside a working device, devices without a driver go: no class, no package from the
    # store, or no class even with one.
    Reset-PC; $orphan = Add-Vdd $null 0; $good = Add-Vdd 'oem33.inf' 0
    Expect 'working beside a classless device' 0 (Removes $orphan) $good { Only $good }
    Reset-PC; $good = Add-Vdd 'oem33.inf' 22; $bare = Add-Vdd $null 28 'Display'
    Expect 'working beside a device with no package' 0 (Removes $bare) $good { Only $good }
    Reset-PC; $good = Add-Vdd 'oem33.inf' 22; $odd = Add-Vdd 'oem33.inf' 0 ''
    Expect 'working beside a classless device with a package' 0 (Removes $odd) $good { Only $good }
    # And devices with a driver error, even while another runs.
    Reset-PC; $good = Add-Vdd 'oem33.inf' 0; $bad = Add-Vdd 'oem33.inf' 43
    Expect 'working beside a driver error' 0 (Removes $bad) $good { Only $good }
    # And a device Windows lists but no longer has present.
    Reset-PC; $good = Add-Vdd 'oem33.inf' 22; $gone = Add-Vdd 'oem33.inf' 22; Set-Vdd $gone Present $false
    Expect 'working beside a device not present' 0 (Removes $gone) $good { Only $good }

    # Two working devices make two monitors, which Windows clones (#302). The app turns its
    # devices off when it quits, so on the PCs that have two both are off: the lowest stays.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    Expect 'three devices off' 0 (Removes $d2, $d3) $d1 { Only $d1 }
    Rerun; Expect 'three devices off, rerun' 0 '' $d1 { Only $d1 }
    # A device runs during Setup, which an app other than this one started: nothing working is
    # removed, the running one is named, and Setup is told with its own exit code.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'device off beside one running' 12 '' $d2 { @(Working).Count -eq 2 }
    Reset-PC; Add-Vdd 'oem33.inf' 0 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null
    Expect 'two running' 12 '' $d1 { @(Working).Count -eq 2 }
    # The broken ones still go beside them.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 0 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'running, off and classless' 12 (Removes $d3) $d2 { @(Get-Vdd).Count -eq 2 }

    # Each extra is tried, and one that stays fails the run with the working device kept. The
    # next run finds it again and removes it.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    $global:EMPC.Sticky = @($d2)
    Expect 'extra device not removed' 1 (Removes $d2, $d3) $d1 { @(Get-Vdd).Count -eq 2 }
    Rerun; Expect 'extra device not removed, retried' 0 (Removes $d2) $d1 { Only $d1 }
    Rerun; Expect 'extra device not removed, done' 0 '' $d1 { Only $d1 }
    # A removal that leaves the device registered but not present is not a removal, and the
    # next run, which still lists it, removes it.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMPC.Phantom = @($d2)
    Expect 'extra device still registered' 1 (Removes $d2) $d1 { @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    Rerun; Expect 'extra device still registered, retried' 0 (Removes $d2) $d1 { Only $d1 }
    # Nor is a PnP query that fails after it.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMPC.FailQueryAfterRemove = $true
    Expect 'device query fails after a removal' 1 (Removes $d2) $d1
    Rerun; Expect 'device query fails after a removal, rerun' 0 '' $d1 { Only $d1 }

    # Devices change between choosing what to remove and removing it, so each is read again
    # first.
    # One that starts while another is removed stays.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMPC.OnRemove = @{$d2 = { Set-Vdd $d3 Problem 0 }}
    Expect 'device starts during a removal' 12 (Removes $d2) $d3 { @(Working).Count -eq 2 }
    # Once any device runs, the devices still to go that are off stay.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMPC.OnRemove = @{$d2 = { Set-Vdd $d1 Problem 0 }}
    Expect 'kept device starts during a removal' 12 (Removes $d2) $d1 { @(Working).Count -eq 2 }
    # The package check reads files: a device that starts during it is read again before the
    # removal, stays, and is the one kept.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMPC.OnPackageCheck = { param($id) if ($id -eq $d2) { Set-Vdd $d2 Problem 0 } }
    Expect 'device starts during its package check' 12 '' $d2 { @(Working).Count -eq 2 }
    # A device without a driver that Windows binds, and that starts, before its last read stays.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    $global:EMPC.OnRunningCheck = { param($id) Set-Vdd $d2 Inf 'oem33.inf'; Set-Vdd $d2 Class 'Display' }
    Expect 'device without a driver bound and started before its last read' 12 '' $d2 { @(Working).Count -eq 2 }
    # One that is still off at its last read goes, as before.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMPC.OnPackageCheck = { param($id) }
    Expect 'device still off after its package check' 0 (Removes $d2) $d1 { Only $d1 }
    # One that goes meanwhile is skipped.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null
    $global:EMPC.OnRemove = @{$d2 = { $global:EMPC.Devices = @($global:EMPC.Devices | Where-Object InstanceId -ne $d3) }}
    Expect 'device goes during a removal' 0 (Removes $d2) $d1 { Only $d1 }
    # A working device that is off goes only when bound to this install's own package, which
    # Windows publishes as an exact copy of the vendor's MttVDD.inf.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem77.inf' 22 | Out-Null
    Expect 'device off, bound to another package' 12 '' $d1 { @(Working).Count -eq 2 }
    # The vendor's package is known by its pinned hash: a file in the vendor's folder proves nothing.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem77.inf' 22 | Out-Null; [IO.File]::WriteAllText($inf, 'another package')
    Expect 'vendor folder names another package' 12 '' $d1 { @(Working).Count -eq 2 }
    # A broken device goes whatever its package.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem77.inf' 43 | Out-Null
    Expect 'broken device bound to another package' 0 (Removes $d2) $d1 { Only $d1 }
    # A removal leaves the device registered without its hardware ids: it is looked up by
    # instance id, so that is not a removal either.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Add-Vdd 'oem33.inf' 22 | Out-Null; $global:EMPC.Stripped = @($d2)
    Expect 'extra device still registered without hardware ids' 1 (Removes $d2) $d1 { @($global:EMPC.Devices | Where-Object InstanceId -eq $d2).Count -eq 1 }

    # A driver another app installed is never changed, extra devices included: one works, so
    # Setup goes on and checks that one.
    Reset-PC; Remove-Item $markerFile; Add-Vdd $old 43 | Out-Null
    Expect 'no ownership marker' 10 '' '' { @(Get-Vdd).Count -eq 1 }
    Reset-PC; Remove-Item $markerFile; Add-Vdd $old 22 | Out-Null; Add-Vdd $old 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not owned, extra devices' 0 '' $d1 { @(Get-Vdd).Count -eq 3 }
    Reset-PC; [IO.File]::WriteAllText($markerFile, "$vendorFolder\unins000.exe`r`n24.12.24")
    Expect 'vendor install changed since Setup recorded it' 10 '' ''
    # Nor is one another app added without the vendor's setup, or with it after Setup's own install.
    Reset-PC; $global:EMPC.Registration = $null; Add-Vdd 'oem77.inf' 43 | Out-Null
    Expect 'not registered, driver error' 10 '' '' { @(Get-Vdd).Count -eq 1 }
    Expect 'silent update, unregistered driver error' 10 '' '' { On 'oem77.inf' 43 } $silent
    Reset-NewPC; Add-Vdd 'oem77.inf' 22 | Out-Null; Add-Vdd $null 0 | Out-Null
    Expect 'not registered, working' 0 '' $d1 { @(Get-Vdd).Count -eq 2 }
    Reset-PC; [IO.File]::WriteAllText($markerFile, 'EternalMonitor')
    Expect 'own install, then a vendor install' 10 '' ''

    # None works. A device without a driver gets the vendor's package in place, which Windows still has
    # and asks nothing about, or else Setup's own, which the update keeps.
    Reset-PC; Add-Vdd $null 28 | Out-Null
    Expect 'device without a driver' 0 'install old' $d1 { Only $d1 }
    Reset-PC; Remove-Item "$store\$old"; Add-Vdd $null 28 | Out-Null
    Expect 'device without a driver, package missing' 0 'stage new, install new' $d1 { Only $d1 }
    Turn-Off; Expect 'device without a driver, package missing, then the update' 0 '' '*' { Only $d1 } $update
    # Two such devices: one is repaired, the other goes.
    Reset-PC; Remove-Item "$store\$old"; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 | Out-Null
    Expect 'two devices without a driver, package missing' 0 "stage new, install new, $(Removes $d2)" $d1 { Only $d1 }
    # Removed in Device Manager, with or without its package. The device Setup adds is recorded.
    Reset-PC; Expect 'missing device' 0 'add, install old' $d1 { (Only $d1) -and (Saved).Devices -contains $d1 }
    Reset-PC; Remove-Item "$store\$old"
    Expect 'missing device and package' 0 'stage new, add, install new' $d1 { (Only $d1) -and (Saved).Packages -contains $bundledHash }
    # Every device has a driver error: a new device replaces them once it works, and is chosen by
    # the same rule.
    Reset-PC; Add-Vdd $old 43 | Out-Null; Add-Vdd $old 43 | Out-Null
    Expect 'every device has a driver error' 0 "add, install old, $(Removes $d1, $d2)" $d3 { Only $d3 }
    # The replacement fails too: only the device this run added is removed.
    Reset-PC; Add-Vdd $old 43 | Out-Null; $global:EMPC.OldStarts = $false
    Expect 'replacement fails' 1 "add, install old, $(Removes $d2)" '' { (On $old 43) -and !(Saved).Devices }
    # Windows puts the package on no device.
    foreach ($way in 'nothing', 'throws') {
        Reset-PC; $global:EMPC.InstallOld = $way
        Expect "package bound to no device, $way" 13 "add, install old, $(Removes $d1)" '' { !(Get-Vdd) }
    }
    # Windows reports removing a broken device that stays: not a success, and the next run
    # keeps the replacement and removes it.
    Reset-PC; Add-Vdd $old 43 | Out-Null; $global:EMPC.Sticky = @($d1)
    Expect 'broken device not removed' 1 "add, install old, $(Removes $d1)" $d2 { @(Get-Vdd).Count -eq 2 -and @(Working).Count -eq 1 }
    Rerun; Expect 'broken device not removed, retried' 0 (Removes $d1) $d2 { Only $d2 }
    # Windows can give the new device the id of the one removed, which is recorded once.
    Reset-NewPC; Expect 'own install' 0 '*' $d1; $global:EMPC.Devices = @(); $global:EMPC.Next = 1
    Expect 'own install, device removed, its id given again' 0 'add, install new' $d1 { (Only $d1) -and @((Saved).Devices).Count -eq 1 }
    # A device of Setup's own install, too.
    Reset-NewPC; Expect 'own install' 0 '*' $d1; $global:EMPC.Devices = @($global:EMPC.Devices | Where-Object InstanceId -ne $d1)
    Expect 'own install, device removed' 0 'add, install new' $d2 { (Only $d2) -and (Saved).Devices -contains $d2 }
    # Another device off on the package Setup ships goes only when Setup added it: other apps ship
    # that package too.
    Turn-Off; Add-Vdd $new 22 | Out-Null
    Expect 'own install beside another app''s device on its package, off' 12 '' $d2 { @(Working).Count -eq 2 }
    $record = Saved; $record.Devices = @($record.Devices) + $d3; [IO.File]::WriteAllText($recordPath, ($record | ConvertTo-Json))
    Expect 'own install, two devices off' 0 (Removes $d3) $d2 { Only $d2 }

    # A PC without the driver: nothing registered, no device bound. Setup adds its own package and
    # one device, records both and the settings it made, on Direct3D 11.
    Reset-NewPC; Expect 'new PC' 0 'stage new, add, install new' $d1 {
        $record = Saved
        (Only $d1) -and (OwnInstall) -and (Finished) -and $record.Devices -contains $d1 -and $record.Packages -contains $bundledHash -and $record.Settings -and
            [IO.File]::ReadAllText($settings).Contains('<D3D12SwapChain>false<') }
    Turn-Off; Expect 'new PC, the update after it' 0 '' '*' { On $new } $update
    Expect 'new PC, next Setup' 0 '' $d1 { Only $d1 }
    # Windows shows no monitor for it, as on many Windows 10 PCs: nothing to go back to.
    Reset-NewPC; $global:EMPC.Monitors = $false
    Expect 'new PC, no monitor' 0 'stage new, add, install new' $d1 { (Only $d1) -and (Finished) }
    # Another app added the package before: Windows asks nothing, and it isn't Setup's.
    Reset-NewPC; Copy-Item $bundledFile "$store\$new"
    Expect 'new PC, package there' 0 'add, install new' $d1 { (Only $d1) -and !(Saved).Packages }
    # Settings and a VDDPATH that were there: the file stays, and the driver is sent to its folder.
    Reset-NewPC; New-Item -ItemType Directory "$root\settings" | Out-Null; [IO.File]::WriteAllText($settings, 'mine'); $global:EMPC.VddPath = 'D:\Gone'
    Expect 'new PC, settings there' 0 '*' $d1 { [IO.File]::ReadAllText($settings) -eq 'mine' -and !(Saved).Settings -and !$global:EMPC.VddPath -and (Saved).VddPath -eq 'D:\Gone' }
    # A marker of a vendor install that is gone since is replaced.
    Reset-NewPC; [IO.File]::WriteAllText($markerFile, $vendorMarker)
    Expect 'vendor install removed by the user' 0 'stage new, add, install new' $d1 { OwnInstall }
    # Devices without a driver go, whoever added them, once Windows has the package. One that stays is
    # a conflict.
    Reset-NewPC; Add-Vdd $null 0 | Out-Null; Add-Vdd $null 28 'Display' | Out-Null
    Expect 'new PC, devices without a driver' 0 "stage new, $(Removes $d1, $d2), add, install new" $d3 { Only $d3 }
    # pnputil can name a restart or no matching device: the driver store decides.
    foreach ($code in 3010, 259) {
        Reset-NewPC; $global:EMPC.Stage = $code
        Expect "new PC, pnputil returns $code" 0 'stage new, add, install new' $d1 { (Only $d1) -and (Finished) }
    }
    # A failure takes back everything Setup added and nothing else: the prompt refused, no way to ask,
    # any other refusal, a package put on no device, or a device that does not start.
    foreach ($code in 0xE0000242, 0xE0000243, 1223, 5) {
        Reset-NewPC; $global:EMPC.Stage = $code; Add-Vdd $null 28 | Out-Null; $global:EMPC.VddPath = 'D:\Gone'
        Expect "new PC, refused with $code" 13 'stage new' '' { (Show-Vdd) -eq "$d1`:::28" -and (Refused) -and (Stored) -eq 'oem77' -and !(Test-Path $markerFile) -and !(Test-Path "$root\settings") -and $global:EMPC.VddPath -eq 'D:\Gone' }
    }
    Reset-NewPC; $global:EMPC.Install = 'nothing'
    Expect 'new PC, package put on no device' 13 "stage new, add, install new, $(Removes $d1), delete new" '' { (Nothing) -and (Refused) }
    # The settings folder is a link: Setup writes nothing there, and takes the install back.
    Reset-NewPC; New-Item -ItemType Directory "$root\elsewhere" | Out-Null; New-Item -ItemType Junction "$root\settings" -Target "$root\elsewhere" | Out-Null
    Expect 'new PC, settings folder is a link' 1 'stage new, delete new' '' { !(Get-ChildItem "$root\elsewhere") -and !(Get-Vdd) -and !(Test-Path $markerFile) }
    (Get-Item "$root\settings").Delete()
    # Windows finishes after a restart: a device that works on the package then is kept.
    Reset-NewPC; $global:EMPC.Install = 'restart'
    Expect 'new PC waits for a restart' 14 'stage new, add, install new' '' { (Saved).Step -eq 'install' -and (Saved).Devices -contains $d1 }
    $global:EMPC.Boot++; Set-Vdd $d1 Inf $new; Set-Vdd $d1 Problem 0
    Expect 'new PC waited, after the restart' 0 '' $d1 { (Only $d1) -and (Finished) }
    Reset-NewPC; $global:EMPC.NewStarts = $false
    Expect 'new PC, driver does not start' 1 "stage new, add, install new, $(Removes $d1), delete new" '' { (Nothing) -and (Refused) }
    # An in-app update does not ask again and does not fail Setup. Running Setup by hand does ask.
    $global:EMPC.NewStarts = $true
    Expect 'new PC, refused before, in-app update' 16 '' '' { Nothing } $silent
    Expect 'new PC, refused before, by hand' 0 'stage new, add, install new' $d2 { (Only $d2) -and (Finished) }
    Reset-NewPC; New-Item -ItemType Directory "$root\settings" | Out-Null; [IO.File]::WriteAllText($settings, 'mine'); $global:EMPC.NewStarts = $false; Copy-Item $bundledFile "$store\$new"
    Expect 'new PC, driver does not start, settings and package not Setup''s' 1 "add, install new, $(Removes $d1)" '' { [IO.File]::ReadAllText($settings) -eq 'mine' -and (Stored) -eq 'oem50 oem77' }
    # What Windows keeps stays recorded: a device makes the next Setup finish, a package is still ours.
    Reset-NewPC; $global:EMPC.NewStarts = $false; $global:EMPC.Sticky = @($d1)
    Expect 'new PC, device cannot be removed' 1 '*' '' { (Saved).Step -eq 'install' -and (Saved).Devices -contains $d1 -and (OwnInstall) }
    $global:EMPC.NewStarts = $true
    Rerun; Expect 'new PC, device removed by the next Setup' 0 "$(Removes $d1), add, install new" $d2 { (Only $d2) -and (Finished) }
    foreach ($way in 'Delete', 'DeleteLies') {
        Reset-NewPC; $global:EMPC.NewStarts = $false; $global:EMPC[$way] = 5
        Expect "new PC, package cannot be deleted, $way" 1 '*' '' { !(Get-Vdd) -and (Saved).Packages -contains $bundledHash -and !(Test-Path $markerFile) }
    }

    # The update: a device that is off on the vendor's package this install registered moves to
    # Setup's, starts on it, shows a monitor and is off again.
    # Only where the app noted that the driver fails here.
    function Reset-Update { Reset-PC; Set-Note 2; Add-Vdd $old 22 | Out-Null }
    # Nothing at all changed: no call, no record, no file written.
    function Untouched { (On $old) -and $global:EMPC.Steps -eq 0 -and !(Test-Path $recordPath) -and (Stored) -eq 'oem33 oem77' }
    foreach ($arguments in $update, $silentUpdate) {
        Reset-PC; Add-Vdd $old 22 | Out-Null
        Expect 'no update, the driver works' 0 '' '*' { (Untouched) -and !(Test-Path "$root\settings") } $arguments
        Reset-Update; Set-Note 1
        Expect 'no update, the driver failed once' 0 '' '*' { Untouched } $arguments
        Reset-Update; Set-Note 5 $true
        Expect 'no update, the panel was lost' 0 '' '*' { Untouched } $arguments
        Reset-Update; [IO.File]::WriteAllText($stateFile, '{"format":1,"failure":{"reason":"attach_timeout","panel_lost":true}}')
        Expect 'no update, the panel was lost with an older app' 0 '' '*' { Untouched } $arguments
        # More than one graphics card, and the built-in screen is on or Windows can't tell.
        $second = [pscustomobject]@{InstanceId='PCI\GPU2';HardwareID=@('PCI\GPU2');Class='Display';Inf='oem2.inf';Problem=0;Present=$true;Status='OK'}
        Reset-Update; $global:EMPC.Devices += $second
        Expect 'no update, two graphics cards and the built-in screen' 0 '' '*' { Untouched } $arguments
        Reset-Update; $global:EMPC.Devices += $second; $global:EMPC.Screens = $null
        Expect 'no update, two graphics cards and screens not read' 0 '' '*' { Untouched } $arguments
        Reset-Update; ($global:EMPC.Devices | Where-Object InstanceId -eq 'PCI\GPU').Class = 'System'; $global:EMPC.Screens = @([pscustomobject]@{Internal=$false})
        Expect 'no update, no graphics card seen' 0 '' '*' { Untouched } $arguments
        # Setups can outlive several drivers. Only the host's note for the registered
        # driver counts, with the same types the host itself would read.
        foreach ($bad in @(
            '{', '', '{"failures":"many"}',
            '{"format":1,"driver":"26.12.3.103","failures":2,"panel_lost":false}',
            '{"format":1,"driver":"unknown","failures":2,"panel_lost":false}',
            '{"format":2,"driver":"25.05.03","failures":2,"panel_lost":false}',
            '{"format":1,"driver":"25.05.03","failures":2}',
            '{"format":1,"driver":"25.05.03","failures":1.7,"panel_lost":false}',
            '{"format":1,"driver":"25.05.03","failures":"2","panel_lost":false}',
            '{"format":1,"driver":"25.05.03","failures":2,"panel_lost":0}',
            '{"failures":2}'
        )) {
            Reset-Update; [IO.File]::WriteAllText($noteFile, $bad)
            Expect "no update, note says '$bad'" 0 '' '*' { Untouched } $arguments
        }
        Reset-Update; [IO.File]::WriteAllText($stateFile, '{')
        Expect 'no update, the app''s record can''t be read' 0 '' '*' { Untouched } $arguments
    }
    Reset-Update; $global:EMPC.Devices += $second; $global:EMPC.Screens = @([pscustomobject]@{Internal=$false})
    Expect 'update, two graphics cards without a built-in screen' 0 'stage new, install new, off' '*' { (On $new) -and (Finished) } $update
    # An update that stopped half way, on a PC that must keep its driver: it goes back.
    Reset-Update; Copy-Item $bundledFile "$store\$new"; Set-Vdd $d1 Inf $new; Set-Note 2 $true
    [IO.File]::WriteAllText($recordPath, (@{Step='update'; Device=$d1; Devices=@($d1); Packages=@($bundledHash)} | ConvertTo-Json))
    Expect 'unfinished update, then the panel was lost' 0 'install old, off, delete new' '*' { (On $old) -and !(Saved).Step -and (Stored) -eq 'oem33 oem77' } $update
    # Setup hears that Windows may ask only where it does.
    foreach ($trusted in $false, $true) {
        Reset-NewPC; $global:EMPC.Trusted = $trusted
        $said = Invoke-DriverStep 6>&1 | Out-String
        if (($said -match "Windows may ask about the driver's publisher now\.") -eq $trusted) { $failures += "publisher trusted $trusted, said $said" }
    }
    function Back { (On $old) -and (Refused) }
    $there = 'stage new, install new, off'; $backAgain = 'install old, off, delete new'
    Reset-Update; Expect 'update' 0 $there '*' { (On $new) -and (Stored) -eq 'oem33 oem50 oem77' -and (Finished) } $update
    Expect 'update, next Setup' 0 '' '*' { On $new } $update
    # The app's own settings file stays as it is.
    Reset-Update; [IO.File]::WriteAllText($settings, '<vdd_settings>')
    Expect 'update, settings there' 0 $there '*' { [IO.File]::ReadAllText($settings) -eq '<vdd_settings>' } $update
    # Another program holds the record for a moment.
    Reset-Update; [IO.File]::WriteAllText($recordPath, '{}'); $global:Held = [IO.File]::Open($recordPath, 'Open', 'Read', 'Read')
    Expect 'update, record held for a moment' 0 $there '*' { (On $new) -and (Finished) } $update
    if ($global:Held) { $global:Held.Dispose(); $global:Held = $null }
    # The device goes back, off, and Setup goes on: refused, no way to ask, not put on the device, no
    # start, no monitor on this driver, or none on any.
    foreach ($code in 0xE0000242, 1223, 5) {
        Reset-Update; $global:EMPC.Stage = $code
        Expect "update refused with $code" 13 'stage new' '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $update
    }
    foreach ($way in 'nothing', 'throws') {
        Reset-Update; $global:EMPC.Install = $way
        Expect "update, package not put on the device, $way" 0 'stage new, install new, delete new' '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $update
    }
    foreach ($flag in 'NewStarts', 'NewMonitor', 'Monitors') {
        Reset-Update; $global:EMPC[$flag] = $false
        Expect "update fails its start check, $flag" 0 "stage new, install new, $backAgain" '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $update
    }
    # An in-app update leaves that package alone from then on. Running Setup by hand tries it again.
    Expect 'update failed before, in-app update' 0 '' '*' { Back } $silentUpdate
    Expect 'update failed before, by hand' 0 "stage new, install new, $backAgain" '*' { Back } $update
    $global:EMPC.Monitors = $true
    Expect 'update failed before, works by hand' 0 $there '*' { (On $new) -and (Finished) } $update
    # A package another app added before stays in the store.
    Reset-Update; Copy-Item $bundledFile "$store\$new"; $global:EMPC.NewMonitor = $false
    Expect 'update fails, package not Setup''s' 0 'install new, install old, off' '*' { (Back) -and (Stored) -eq 'oem33 oem50 oem77' } $update
    # Windows needs a restart: nothing is taken back, and nothing is decided before it.
    Reset-Update; $global:EMPC.Install = 'restart'
    Expect 'update waits for a restart' 14 'stage new, install new' '*' { (On $old) -and (Saved).Step -eq 'update' -and (Stored) -eq 'oem33 oem50 oem77' } $update
    Expect 'update waits, Setup again' 14 '' '' { On $old }
    $global:EMPC.Boot++; $global:EMPC.Install = 'ok'; Set-Vdd $d1 Inf $new
    Expect 'update waited, after the restart' 0 'on, off' '*' { (On $new) -and (Finished) } $update
    Reset-Update; $global:EMPC.Install = 'restart'; Expect 'update waits again' 14 '*' '*' { $true } $update
    $global:EMPC.Boot++; $global:EMPC.Install = 'ok'; Set-Vdd $d1 Inf $new; $global:EMPC.NewMonitor = $false
    Expect 'update waited, fails after the restart' 0 "on, $backAgain" '*' { Back } $update
    # The new package cannot be deleted: the previous driver is back all the same, and an in-app update
    # tries again, since Windows has the package, and deletes it then.
    Reset-Update; $global:EMPC.NewStarts = $false; $global:EMPC.Delete = 5
    Expect 'update fails, package cannot be deleted' 0 "stage new, install new, $backAgain" '*' { (Back) -and (Saved).Packages -contains $bundledHash } $update
    $global:EMPC.Delete = 0
    Expect 'update failed, package deleted later' 0 "install new, $backAgain" '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $silentUpdate
    # The previous driver cannot be put back: Setup fails, and the next one tries that again.
    Reset-Update; $global:EMPC.NewStarts = $false; $global:EMPC.OldStarts = $false
    Expect 'update fails, previous driver back but does not start' 1 'stage new, install new, install old' '*' { (On $old 43) -and (Saved).Step -eq 'update' } $update
    foreach ($way in 'nothing', 'throws') {
        Reset-Update; $global:EMPC.NewStarts = $false; $global:EMPC.InstallOld = $way
        Expect "update fails, previous driver not back, $way" 1 'stage new, install new, install old' '*' { (On $new 43) -and (Saved).Step -eq 'update' } $update
        $global:EMPC.InstallOld = 'ok'; Set-Vdd $d1 Problem 22
        Expect "update failed, previous driver back later, $way" 0 $backAgain '*' { Back } $silentUpdate
    }
    # Windows refuses once to turn the device off, as right after an install.
    Reset-Update; $global:EMPC.DisableRefuses = 1
    Expect 'update, turned off at the second try' 0 'stage new, install new, off, off' '*' { (On $new) -and (Finished) } $update
    # The device cannot be turned off after its start check: not a success either way.
    foreach ($way in 'DisableThrows', 'DisableIgnored') {
        Reset-Update; $global:EMPC[$way] = $true
        Expect "update, $way" 1 'stage new, install new, off, off, off, install old, off, off, off' '*' { (On $old 0) -and (Saved).Step -eq 'update' } $update
    }
    # 0.3.8 over Setup's own install, cut short by a crash: the vendor's setup replaced the device and
    # registered nothing, and its files are zeros. The device is still this install's, moves to
    # Setup's package, and its driver gets settings it can read.
    Reset-NewPC
    [IO.File]::WriteAllText($markerFile, 'EternalMonitor'); [IO.File]::WriteAllText($recordPath, (@{Devices=@($d2); Settings=$true} | ConvertTo-Json))
    Set-Note 2; [IO.File]::WriteAllBytes($settings, (New-Object byte[] 2789))
    [IO.File]::WriteAllText("$store\$old", 'MttVDD 25.05.03'); Add-Vdd $old 0 | Out-Null
    Expect '0.3.8 cut short, next Setup' 0 '' $d1 { Only $d1 }
    Turn-Off
    [IO.File]::WriteAllText($noteFile, '{"format":1,"driver":"26.12.3.103","failures":2,"panel_lost":false}')
    Expect '0.3.8 cut short, failures on a different driver' 0 '' '*' { On $old } $update
    Set-Note 2
    Expect '0.3.8 cut short, then the update' 0 $there '*' { (On $new) -and (Finished) -and (Saved).Devices -contains $d1 -and [IO.File]::ReadAllText($settings).Contains('<D3D12SwapChain>false<') } $update
    # Left alone: a device that runs, none, two, a broken one, another package, another app's.
    foreach ($left in @(@($old, 0), @($old, 43), @('oem77.inf', 22))) {
        Reset-PC; Set-Note 2; Add-Vdd $left[0] $left[1] | Out-Null
        Expect "no update, $left" 0 '' '*' { On $left[0] $left[1] } $update
    }
    Reset-PC; Set-Note 2; Expect 'no update, no device' 0 '' '*' { !(Get-Vdd) } $update
    Reset-PC; Set-Note 2; Add-Vdd $old 22 | Out-Null; Add-Vdd $old 22 | Out-Null
    Expect 'no update, two devices' 0 '' '*' { @(Working).Count -eq 2 } $update
    Reset-Update; Remove-Item $markerFile
    Expect 'no update, not owned' 0 '' '*' { On $old } $update

    # Setup stops dead before each step of a new install and of an update, as at a crash or when its
    # deadline ends it. The next Setup finishes. If the deadline takes the step back instead, the PC is
    # as before. If the driver turns out not to start, an updated PC has its driver back.
    # The step that adds the package has nothing to take back.
    Reset-NewPC
    foreach ($pc in Get-StoppedPCs 'vdd-driver-repair.ps1' @{Package=$true}) {
        $at = "package stopped before step $($pc.Split('-')[-1])"
        Restore-PC $pc; Expect "$at, next Setup" 0 'stage new, add, install new' $d1 { (Only $d1) -and (Finished) -and (Saved).Packages -contains $bundledHash }
    }
    $package = @{Package=$true}
    Reset-NewPC; $global:EMPC.VddPath = 'D:\Gone'; Expect 'package first' 0 'stage new' '*' { !(Get-Vdd) -and !(Test-Path $markerFile) } $package
    $stopped = @(Get-StoppedPCs 'vdd-driver-repair.ps1' @{})
    if ($stopped.Count -lt 9) { $failures += "The new install stopped at only $($stopped.Count) steps: update this test" }
    foreach ($pc in $stopped) {
        $at = "new PC stopped before step $($pc.Split('-')[-1])"
        Restore-PC $pc; Expect "$at, next Setup" 0 '*' '*' { @(Get-Vdd).Count -eq 1 -and @(Working).Count -eq 1 -and (Finished) -and (OwnInstall) -and (Test-Path $settings) -and !$global:EMPC.VddPath }
        Turn-Off; Expect "$at, then the update" 0 '' '*' { On $new } $update
        Restore-PC $pc
        # A stop between adding the device and recording it leaves one without a driver, which the
        # next Setup removes.
        if ((Saved).Step) { Expect "$at, taken back" 1 '*' '*' { (Show-Vdd) -in '', "$d1`:Display::28" -and !(Test-Path $markerFile) -and !(Test-Path "$root\settings") -and (Stored) -eq 'oem77' -and (Refused) -and $global:EMPC.VddPath -eq 'D:\Gone' } $undo }
    }
    Reset-Update; Expect 'package first, for an update' 0 'stage new' '*' { On $old } $package
    $stopped = @(Get-StoppedPCs 'vdd-driver-repair.ps1' $update 16)
    if ($stopped.Count -lt 4) { $failures += "The update stopped at only $($stopped.Count) steps: update this test" }
    foreach ($pc in $stopped) {
        $at = "update stopped before step $($pc.Split('-')[-1])"
        Restore-PC $pc; Expect "$at, next Setup" 0 '*' '*' { @(Working).Count -eq 1 }
        Turn-Off; Expect "$at, next update" 0 '*' '*' { (On $new) -and (Finished) } $update
        Restore-PC $pc; $global:EMPC.NewMonitor = $false
        Turn-Off; Expect "$at, next update fails" 0 '*' '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $update
        Restore-PC $pc
        if ((Saved).Step) { Expect "$at, taken back" 0 '*' '*' { (Back) -and (Stored) -eq 'oem33 oem77' } $undo }
    }

    # The deadline passed. Only a step of the package Setup ships, or Windows' open prompt for it, makes
    # it refused.
    Reset-PC; Add-Vdd $old 22 | Out-Null
    Expect 'deadline passed in a repair' 1 '' '*' { (On $old) -and !(Saved).Refused } $undo
    # The prompt stays open, and a late answer adds the package, which stays Setup's.
    Reset-NewPC; [IO.File]::WriteAllText($markerFile, 'EternalMonitor'); [IO.File]::WriteAllText($recordPath, (@{Step='install'; Packages=@($bundledHash)} | ConvertTo-Json))
    Expect 'deadline passed at the prompt' 13 '' '*' { (Refused) -and (Saved).Packages -contains $bundledHash -and !(Test-Path $markerFile) } $undo
    # Running out of time with the package there is a driver that hangs, not a refusal by Windows.
    Reset-NewPC; [IO.File]::WriteAllText($markerFile, 'EternalMonitor'); Copy-Item $bundledFile "$store\$new"
    [IO.File]::WriteAllText($recordPath, (@{Step='install'; Packages=@($bundledHash)} | ConvertTo-Json))
    Expect 'deadline passed with the package there' 1 'delete new' '*' { (Refused) -and !(Test-Path $markerFile) } $undo
    # The same while an update asked: nothing has changed on the device.
    Reset-Update; [IO.File]::WriteAllText($recordPath, (@{Packages=@($bundledHash)} | ConvertTo-Json))
    Expect 'update, deadline passed at the prompt, taken back' 13 '' '*' { Back } $undo
    Reset-NewPC; [IO.File]::WriteAllText($recordPath, (@{Refused=$bundledHash; Packages=@($bundledHash)} | ConvertTo-Json))
    # An in-app update meanwhile asks nothing, and still knows the package once it is there.
    Expect 'deadline passed at the prompt, in-app update' 16 '' '' { (Refused) -and (Saved).Packages -contains $bundledHash } $silent
    Copy-Item $bundledFile "$store\$new"
    Expect 'deadline passed at the prompt, answered later' 0 'add, install new' $d1 { (Only $d1) -and (Saved).Packages -contains $bundledHash } $silent
    Reset-Update; [IO.File]::WriteAllText($recordPath, (@{Refused=$bundledHash; Packages=@($bundledHash)} | ConvertTo-Json))
    Expect 'update, deadline passed at the prompt' 0 '' '*' { (Back) -and (Saved).Packages -contains $bundledHash } $silentUpdate
    Copy-Item $bundledFile "$store\$new"
    Expect 'update, deadline passed at the prompt, answered later' 0 'install new, off' '*' { (On $new) -and (Finished) } $silentUpdate
    # An update is taken back on its own device only.
    Reset-PC; Add-Vdd $old 22 | Out-Null; Copy-Item $bundledFile "$store\$new"; Add-Vdd $new 43 | Out-Null
    [IO.File]::WriteAllText($recordPath, (@{Step='update'; Device=$d2; Devices=@($d2)} | ConvertTo-Json))
    Expect 'deadline passed in an update' 0 '*' '*' { (Show-Vdd) -eq "$d1`:Display:$old`:22 $d2`:Display:$old`:22" -and (Refused) } $undo

    # The deadline, with real processes: the exit code and arguments pass through, and a script that
    # doesn't end is stopped with what it started, then taken back.
    if (Test-Path "$ScriptsPath\vdd-run.ps1") {
        $env:windir = $windir
        New-Item -ItemType Directory "$root\run" | Out-Null
        Copy-Item "$ScriptsPath\vdd-run.ps1" "$root\run"
        $powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
        [IO.File]::WriteAllText("$root\run\quick.ps1", 'param([switch]$Silent, [string]$KeptPath) Write-Output "silent=$Silent path=$KeptPath"; exit 12')
        [IO.File]::WriteAllText("$root\run\vdd-driver-repair.ps1", @'
param([switch]$Undo)
if ($Undo) { Write-Output 'taken back'; exit 13 }
$ping = Start-Process -PassThru -WindowStyle Hidden ping.exe '-n 60 127.0.0.1'
[IO.File]::WriteAllText("$PSScriptRoot\ping.txt", $ping.Id); Start-Sleep 60
'@)
        $said = & $powershell -NoProfile -ExecutionPolicy Bypass -File "$root\run\vdd-run.ps1" -Seconds 30 -Script quick.ps1 -Silent -KeptPath 'C:\a folder\kept.txt' | Out-String
        if ($LASTEXITCODE -ne 12 -or $said.Trim() -ne 'silent=True path=C:\a folder\kept.txt') { $failures += "deadline kept: exit $LASTEXITCODE, said $said" }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $said = & $powershell -NoProfile -ExecutionPolicy Bypass -File "$root\run\vdd-run.ps1" -Seconds 4 -Script vdd-driver-repair.ps1 -Silent | Out-String
        $code = $LASTEXITCODE
        $ping = if (Test-Path "$root\run\ping.txt") { Get-Process -Id ([IO.File]::ReadAllText("$root\run\ping.txt")) -ErrorAction SilentlyContinue }
        if ($code -ne 13 -or $said -notmatch 'was stopped' -or $said -notmatch 'taken back' -or $ping -or $clock.Elapsed.TotalSeconds -gt 40) { $failures += "deadline passed: exit $code after $([int]$clock.Elapsed.TotalSeconds) s, left running '$($ping.Id)', said $said" }
        $env:windir = "$root\windows"
    } else { $failures += 'There is no deadline: vdd-run.ps1 is missing' }

    $window = Get-Content -Raw (Join-Path $PSScriptRoot '..\window.iss')
    if (!(Test-DriverWindow $window)) { $failures += 'The driver prompt and the movable window no longer work together' }
    $brokenWindows = [ordered]@{
        'cannot move' = $window.Replace('  LetItMove;', '')
        'takes focus during drag' = $window.Replace('if not StaysHidden and (GetCapture = 0) then', 'if not StaysHidden then')
        'starts Setup during drag' = $window.Replace('if PressNext and (GetCapture = 0) then', 'if PressNext then')
        'enables the window behind a prompt' = $window.Replace('GetLastActivePopup(WizardForm.Handle)', 'WizardForm.Handle')
    }
    foreach ($case in $brokenWindows.Keys) {
        if ($brokenWindows[$case] -ceq $window -or (Test-DriverWindow $brokenWindows[$case])) {
            $failures += "The driver window check missed a broken copy: $case"
        }
    }

    $failures += @(Get-SetupFailures $iss)
    # Each broken copy of Setup must fail.
    $broken = [ordered]@{
        'vendor setup back' = $iss.Replace('; Check the screens after the display steps', "Filename: `"{app}\driver\vdd-setup-x64.exe`"`r`n; Check the screens after the display steps")
        'no update' = [regex]::Replace($iss, '(?m)^  UpdateVddDriver;\r?\n', '')
        'driver checked after it failed' = $iss.Replace('if not (VddNeedsRestart or VddInstallFailed) then', 'if not VddNeedsRestart then')
        'on over the restart' = [regex]::Replace($iss, "(?m)^    RunVddTaskStep\('vdd-toggle\.ps1'[^\n]*\n", "    Log('');`n")
        'the driver step waits as long as the prompt' = $iss.Replace("RunVddScript('vdd-driver-repair.ps1', VddSilentArgument + Args, VddStepSeconds)", "RunVddScript('vdd-driver-repair.ps1', VddSilentArgument + Args, VddPromptSeconds)")
        'window stays behind' = [regex]::Replace($iss, '(?m)^    WindowsAsksNow;\r?\n', '')
        'failed update passes' = $iss.Replace('VddUpdateFailed := (ExitCode <> 0) and (ExitCode <> 13) and not VddNeedsRestart;', 'VddUpdateFailed := ExitCode = -1;')
        'failed update leaves the display on' = $iss.Replace('if VddNeedsRestart or VddUpdateFailed then', 'if VddNeedsRestart then')
        'in-app updates ask again' = $iss.Replace("    Result := '-Silent ';", "    Result := '';")
        'no deadline' = $iss.Replace('scripts\vdd-run.ps1', 'scripts\vdd-driver-repair.ps1')
        'uninstall without a deadline' = $iss.Replace('vdd-run.ps1"" -Seconds 300 -Script vdd-driver-remove.ps1"', 'vdd-driver-remove.ps1"""')
        'an hour for the prompt' = $iss.Replace('VddPromptSeconds = 360;', 'VddPromptSeconds = 3600;')
        'restart not offered' = $iss.Replace('  Result := VddNeedsRestart;', '  Result := False;')
        'shared functions not shipped' = [regex]::Replace($iss, '(?m)^Source: "scripts\\vdd-device\.ps1".*\r?\n', '')
        'kept device not passed' = $iss.Replace("RunVddScript('vdd-driver-verify.ps1', VddKeptArgument,", "RunVddScript('vdd-driver-verify.ps1', '',")
        'kept path outside the temp folder' = $iss.Replace("VddKeptPath = '{tmp}\vdd-kept.txt';", "VddKeptPath = '{app}\vdd-kept.txt';")
        'kept extras fail Setup' = $iss.Replace('if ExitCode = 12 then begin', 'if ExitCode = 15 then begin')
        'unbound package gets the repair message' = $iss.Replace('    13: Message := VddNotBoundMessage;', '')
    }
    foreach ($case in $broken.Keys) {
        if ($broken[$case] -ceq $iss) { $failures += "The '$case' copy is the real Setup; update this test" }
        elseif (!@(Get-SetupFailures $broken[$case])) { $failures += "The Setup checks pass a broken copy: $case" }
    }
    if ($failures) { throw "Repair checks failed:`n  " + ($failures -join "`n  ") }
    Write-Output "PASS: devices kept and removed, changes during a removal, another app's driver, repairs, new PC, refusals and failures taken back, not asked again, update, failed update put back, restart, package or device that stays, stopped before every step, deadline, Setup wiring; $($broken.Count) broken Setup copies rejected"
} finally {
    Remove-Scratch $windir
}
