# Static checks for Setup on Windows 10, where Windows adds the virtual display only on some
# PCs: Setup installs the Virtual Display Driver and its tasks, repairs and checks it, as on
# Windows 11, but a failed repair or check is logged instead of failing Setup. Windows 11 is
# unchanged. Nothing is compiled or installed. The checks also run against broken copies of
# the script, which they must reject.
param([string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' }
$iss = Get-Content -Raw -Encoding UTF8 $source

# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}

function Get-Failures([string]$Text) {
    $failures = @()
    if ($Text -notmatch '(?m)^\s*FirstWindows11Build = 22000;') {
        $failures += 'The first Windows 11 build is not 22000'
    }
    $isWindows11 = Get-Routine $Text 'function IsWindows11: Boolean;'
    if ($isWindows11 -notmatch 'GetWindowsVersionEx\((\w+)\);' -or
        $isWindows11 -notmatch "Result := $($Matches[1])\.Build >= FirstWindows11Build;") {
        $failures += 'IsWindows11 does not compare the Windows build with the first Windows 11 build'
    }

    # Only a failed driver step and the camera depend on the Windows version: nothing else is
    # skipped on Windows 10, which has no such cameras.
    $fail = Get-Routine $Text 'procedure FailVddStep(const Message: String);'
    $rest = $Text
    $camera = @(
        'Source: "{#CameraSource}"; DestDir: "{app}"; DestName: "{#CameraDll}"; Flags: onlyifdoesntexist sign; Check: IsWindows11 and not IsArm64'
        'Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}"; Flags: uninsdeletekey; Check: IsWindows11 and not IsArm64'
        'Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}\InprocServer32"; ValueType: string; ValueName: ""; ValueData: "{app}\{#CameraDll}"; Check: IsWindows11 and not IsArm64'
        'Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}\InprocServer32"; ValueType: string; ValueName: "ThreadingModel"; ValueData: "Both"; Check: IsWindows11 and not IsArm64')
    foreach ($line in $camera) {
        if (@($Text -split "\r?\n" | Where-Object { $_ -ceq $line }).Count -ne 1) {
            $failures += "The camera is not for Windows 11 only: $line"
        }
        $rest = $rest.Replace($line, '')
    }
    foreach ($routine in @($isWindows11, $fail) | Where-Object { $_ }) { $rest = $rest.Replace($routine, '') }
    if (!$fail -or $rest -match '\bIsWindows11\b|GetWindowsVersion|WindowsRunsVdd') {
        $failures += 'Setup reads the Windows version outside FailVddStep and the camera'
    }

    # A PC can have Windows PowerShell installed without it being on PATH.
    $scripts = $Text -split "\r?\n" | Where-Object { $_ -match '^Filename: .*\.ps1""' }
    if (!$Text.Contains('#define WindowsPowerShell "{sys}\WindowsPowerShell\v1.0\powershell.exe"') -or
        ($scripts | Where-Object { !$_.StartsWith('Filename: "{#WindowsPowerShell}";') })) {
        $failures += 'Setup and Uninstall must launch scripts with the system copy of Windows PowerShell'
    }

    # A driver failure must never skip task registration.
    $tasks = $scripts | Where-Object { $_ -match 'vdd-tasks-setup\.ps1' }
    if (@($tasks).Count -ne 1 -or $tasks -match 'Check:|skipifsilent|postinstall' -or
        $tasks -notmatch 'BeforeInstall: RepairVddDriver; AfterInstall: FinishVddTasks') {
        $failures += 'Setup does not register and check the tasks on every driver-bundled install'
    }
    $finish = Get-Routine $Text 'procedure FinishVddTasks;'
    $runMarker = [regex]::Match(($tasks -join "`n"), '-ResultMarker ""([^"]+)""')
    $checkedMarker = [regex]::Match($finish, "Marker := ExpandConstant\('([^']+)'\);")
    if (!$runMarker.Success -or !$checkedMarker.Success -or
        $runMarker.Groups[1].Value -cne $checkedMarker.Groups[1].Value) {
        $failures += 'The task [Run] entry and its completion check use different marker paths'
    }
    $runner = (Get-Routine $Text 'function RunVddScript(const Script, Args: String; Seconds: Integer): Integer;') +
        (Get-Routine $Text 'procedure RunVddTaskStep(const Script, Args, Step: String);')
    if ($finish -notmatch "(?s)if not FileExists\(Marker\) then begin.*?RunVddTaskStep\('vdd-tasks-setup\.ps1', '-ResultMarker `"' \+ Marker" -or
        $runner -notmatch '(?s)ExecAndLogOutput\(.*?ewWaitUntilTerminated.*?try\s*Log\([^\n]*RunVddScript\(Script, Args, VddStepSeconds\)' -or
        $finish -notmatch '(?s)VddTasksFailed := not FileExists\(Marker\);\s*if VddTasksFailed then\s*Log\([^\n]*after two attempts' -or
        $finish -notmatch '(?s)if VddInstallFailed or VddNeedsRestart or VddRefusedBefore then\s*exit;\s*UpdateVddDriver;\s*(?:\{[^}]*\}\s*)*if VddNeedsRestart or VddUpdateFailed then\s*RunVddTaskStep\([^\n]*\n\s*if not \(VddNeedsRestart or VddInstallFailed\) then\s*VerifyVddDriver;\s*end;' -or
        $finish -match 'FailVddStep\(|VddInstallFailed\s*:=|RaiseException\(') {
        $failures += 'Setup does not retry unverified registration once and log the result independently of the driver'
    }
    $exitCode = Get-Routine $Text 'function GetCustomSetupExitCode: Integer;'
    if ($exitCode -notmatch '(?s)Result := 0;\s*if VddInstallFailed then\s*Result := 20\s*else if VddTasksFailed and WizardSilent then\s*Result := 21;') {
        $failures += 'Setup does not report task failure only to a silent caller or preserve driver failure priority'
    }
    if ($finish -notmatch "(?s)Log\('Both virtual display tasks were verified\.'\);\s*if VddOtherAppUnavailable then\s*exit;\s*(?:\{[^}]*\}\s*)*RunVddTaskStep\('vdd-toggle\.ps1', '-Action disable'" -or
        [regex]::Matches($finish, "RunVddTaskStep\('vdd-toggle\.ps1'").Count -ne 2) {
        $failures += 'Setup does not attempt one device disable after the task registration outcome, and one more before a restart or after a failed update'
    }

    # A failed step fails Setup on Windows 11 only (build 22000 and later): it sets the failure
    # exit code, and Setup's last page says Message. On Windows 10 it is logged and Setup goes on.
    if ($fail -notmatch '(?s)\nbegin\s*if not IsWindows11 then begin\s*Log\([^;]*\);\s*exit;\s*end;\s*VddInstallFailed := True;\s*Problem := Message;\s*Log\([^\n]*\);\s*end;$') {
        $failures += 'FailVddStep does not fail Setup on Windows 11 only'
    }

    # Repair, update and verify run their scripts on every Windows, with nothing before them, and hand
    # every failure to FailVddStep: a script that can't start (-1) or exits non-zero. Repair: any code
    # but 0, 12 (extra devices kept), 14 (a restart is needed) and 16 (refused before), with its
    # own message for 13. Exit 10 is an unavailable third-party driver: only an interactive
    # install reports it. Update: any but 0, 13 (Windows didn't take the package) and 14.
    $steps = [ordered]@{
        'procedure RepairVddDriver;' = '(?s)\nbegin\s*(?:\{[^}]*\}\s*)*ExitCode := RunVddDriverStep\([^;]*;\s*if ExitCode = 0 then\s*exit;\s*(?:\{[^}]*\}\s*)*if ExitCode = 12 then begin\s*Log\([^;]*\);\s*exit;\s*end;\s*(?:\{[^}]*\}\s*)*VddNeedsRestart := ExitCode = 14;\s*VddRefusedBefore := ExitCode = 16;\s*if VddNeedsRestart or VddRefusedBefore then\s*exit;\s*(?:\{[^}]*\}\s*)*VddOtherAppUnavailable := ExitCode = 10;\s*if VddOtherAppUnavailable then begin\s*Log\([^\n]*\);\s*if not WizardSilent then\s*FailVddStep\(''ProblemOtherApp''\);\s*exit;\s*end;\s*case ExitCode of\s*13: Message := VddNotBoundMessage;\s*else\s*Message := [^\n]*\n\s*end;\s*FailVddStep\(Message\);\s*end;$'
        'procedure UpdateVddDriver;' = '(?s)\nbegin\s*ExitCode := RunVddDriverStep\([^;]*-Update[^;]*;\s*VddNeedsRestart := ExitCode = 14;\s*VddUpdateFailed := \(ExitCode <> 0\) and \(ExitCode <> 13\) and not VddNeedsRestart;\s*if VddUpdateFailed then\s*FailVddStep\([^\n]*\);\s*end;$'
        'procedure VerifyVddDriver;' = '(?s)\nbegin\s*(?:\{[^}]*\}\s*)*if RunVddScript\([^;]*?vdd-driver-verify\.ps1[^;]*?\) <> 0 then\s*FailVddStep\(VddNotBoundMessage\);\s*end;$'
    }
    if ($runner -notmatch '(?s)ewWaitUntilTerminated, Result, @VddScriptSays\) then\s*Result := -1;') { $failures += 'A driver script that can''t start counts as done' }
    foreach ($routine in $steps.Keys) {
        if ((Get-Routine $Text $routine) -notmatch $steps[$routine]) {
            $failures += "$($routine.Split(' ')[1].TrimEnd(';')) does not run its script on every Windows and hand each failure to FailVddStep"
        }
    }
    $failures
}

$failures = @(Get-Failures $iss)
if ($failures) { throw "Windows 10 checks failed:`n  " + ($failures -join "`n  ") }

# Each broken copy must fail.
function Add-AfterBegin([string]$Text, [string]$Header, [string]$Line) {
    [regex]::Replace($Text, '(?s)(\n' + [regex]::Escape($Header) + '.*?\nbegin\r?\n)', "`$1$Line`n")
}
$broken = [ordered]@{
    'Windows 10 build' = $iss.Replace('FirstWindows11Build = 22000;', 'FirstWindows11Build = 19041;')
    'build not read' = $iss.Replace('Result := Windows.Build >= FirstWindows11Build;', 'Result := True;')
    'app on Windows 11 only' = $iss.Replace('DestDir: "{app}"; Flags: ignoreversion sign', 'DestDir: "{app}"; Flags: ignoreversion sign; Check: IsWindows11')
    'camera file on Windows 10' = $iss.Replace('onlyifdoesntexist sign; Check: IsWindows11 and not IsArm64', 'onlyifdoesntexist sign')
    'camera registered on Windows 10' = $iss.Replace('ValueData: "{app}\{#CameraDll}"; Check: IsWindows11 and not IsArm64', 'ValueData: "{app}\{#CameraDll}"')
    'camera stays registered' = $iss.Replace('Flags: uninsdeletekey; ', '')
    'PowerShell depends on PATH' = $iss.Replace('Filename: "{#WindowsPowerShell}"', 'Filename: "powershell.exe"')
    'incorrect PowerShell directory' = $iss.Replace('{sys}\WindowsPowerShell', '{app}\WindowsPowerShell')
    'tasks on Windows 11 only' = $iss.Replace('BeforeInstall: RepairVddDriver;', 'Check: IsWindows11; BeforeInstall: RepairVddDriver;')
    'tasks skipped after a driver failure' = $iss.Replace('BeforeInstall: RepairVddDriver;', 'Check: VddInstallSucceeded; BeforeInstall: RepairVddDriver;')
    'retry skipped' = $iss.Replace('if not FileExists(Marker) then begin', 'if False then begin')
    'retry failure not logged' = $iss.Replace('could not be verified after two attempts', 'done')
    'marker paths differ' = $iss.Replace("Marker := ExpandConstant('{tmp}\vdd-tasks-verified');", "Marker := ExpandConstant('{tmp}\other-marker');")
    'task exit code missing' = $iss.Replace('Result := 21;', 'Result := 0;')
    'task exit code during interactive setup' = $iss.Replace('VddTasksFailed and WizardSilent', 'VddTasksFailed')
    'unavailable third-party driver is disabled' = $iss.Replace('  if VddOtherAppUnavailable then', '  if False then')
    'unavailable third-party driver blocks an in-app update' = $iss.Replace("    if not WizardSilent then", "    if True then")
    'another driver error is treated as a third-party problem' = $iss.Replace('VddOtherAppUnavailable := ExitCode = 10;', 'VddOtherAppUnavailable := ExitCode = 13;')
    'disable skipped after failed registration' = $iss.Replace("  RunVddTaskStep('vdd-toggle.ps1'", "  if not VddTasksFailed then RunVddTaskStep('vdd-toggle.ps1'")
    'repair skipped on Windows 10' = Add-AfterBegin $iss 'procedure RepairVddDriver;' '  if not IsWindows11 then exit;'
    'verify skipped on Windows 10' = Add-AfterBegin $iss 'procedure VerifyVddDriver;' '  if not IsWindows11 then exit;'
    'repair skipped' = Add-AfterBegin $iss 'procedure RepairVddDriver;' '  exit;'
    'failure fails Windows 10' = $iss.Replace('  if not IsWindows11 then begin', '  if False then begin')
    'failure not said' = [regex]::Replace($iss, '\r?\n  Problem := Message;', '')
    'verify fails by itself' = $iss.Replace('FailVddStep(VddNotBoundMessage);', 'Log(VddNotBoundMessage);')
    'unbound package gets the repair message' = $iss.Replace('    13: Message := VddNotBoundMessage;', '')
    'repair fails by itself' = $iss.Replace('  FailVddStep(Message);', '  VddInstallFailed := True; Log(Message);')
    'cutoff off by one' = $iss.Replace('Result := Windows.Build >= FirstWindows11Build;', 'Result := Windows.Build > FirstWindows11Build;')
    'failure only logged on Windows 11' = $iss.Replace('  if not IsWindows11 then begin', '  if True then begin')
    'failure logged on Windows 11 and fails Windows 10' = $iss.Replace('  if not IsWindows11 then begin', '  if IsWindows11 then begin')
    'failure exit code dropped' = [regex]::Replace($iss, '\r?\n  VddInstallFailed := True;', '')
    'repair accepts failures' = $iss.Replace('  if ExitCode = 0 then', '  if ExitCode <> 0 then')
    'script that cannot start accepted' = $iss.Replace('    Result := -1;', '    Result := 0;')
    'failed update accepted' = $iss.Replace('  VddUpdateFailed := (ExitCode <> 0) and (ExitCode <> 13) and not VddNeedsRestart;', '  VddUpdateFailed := ExitCode = 1;')
    'update skipped on Windows 10' = Add-AfterBegin $iss 'procedure UpdateVddDriver;' '  if not IsWindows11 then exit;'
    'kept extra devices fail Setup' = [regex]::Replace($iss, '(?s)\r?\n  if ExitCode = 12 then begin.*?\n  end;', '')
    'any repair failure accepted as kept extras' = $iss.Replace('  if ExitCode = 12 then begin', '  if ExitCode <> 0 then begin')
    'verify accepts failures' = $iss.Replace('VddStepSeconds) <> 0 then', 'VddStepSeconds) = 0 then')
}
foreach ($case in $broken.Keys) {
    if ($broken[$case] -ceq $iss) { throw "The '$case' copy is the real script; update this test" }
    if (!@(Get-Failures $broken[$case])) { throw "The checks pass a broken script: $case" }
}
Write-Output "PASS: Windows 10 installs the driver and its tasks, repairs and checks it, and a failed step fails Setup on Windows 11 only; $($broken.Count) broken copies rejected"
