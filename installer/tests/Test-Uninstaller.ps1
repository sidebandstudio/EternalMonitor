# Static checks for the uninstaller: it asks before anything is removed, with No preselected and
# never in a silent run; it stops before its first change while the app is open; and Setup never
# runs any of it, so an update or a repair loses no settings. What it deletes is ours, also in a
# folder shared with another program. Nothing is compiled or installed.
# The checks also run against broken copies of the script, which they must reject.
param([string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' }
$iss = (Get-Content -Raw -Encoding UTF8 $source) -replace "\r\n", "`n"

# One [Code] routine, from its header to its closing "end;".
function Get-Routine([string]$Text, [string]$Header) {
    [regex]::Match($Text, '(?s)\n' + [regex]::Escape($Header) + '.*?\nend;').Value
}

function Get-Failures([string]$Text) {
    $failures = @()
    $steps = Get-Routine $Text 'procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);'
    $person = Get-Routine $Text 'procedure CleanUpForPerson(const App: String);'
    $closed = Get-Routine $Text 'function ClosedForGood(const App, Renamed: String): Boolean;'
    $runs = Get-Routine $Text 'function StillRuns(const FileName: String): Boolean;'
    $rename = Get-Routine $Text 'function Renames(const OldName, NewName: String): Boolean;'
    $others = Get-Routine $Text 'procedure RemoveOtherUninstallers;'
    $ours = Get-Routine $Text 'function IsOurs(const List: String): Boolean;'
    $camera = Get-Routine $Text 'procedure RemoveCamera;'
    $cameraFiles = Get-Routine $Text 'procedure RemoveCameraFiles;'
    $everybody = Get-Routine $Text 'procedure RemoveCameraOfEverybody;'
    if (!$steps -or !$person -or !$closed -or !$runs -or !$rename -or !$camera -or !$cameraFiles -or !$everybody) { return @('The uninstaller has no steps of its own') }

    if ($steps -notmatch "(?s)if \(CurUninstallStep = usAppMutexCheck\) and not UninstallSilent then\s+RemoveSettings := MsgBox\(CustomMessage\('RemoveSettings'\), mbConfirmation,\s+MB_YESNO or MB_DEFBUTTON2\) = IDYES;") {
        $failures += 'The question is not asked first, with No preselected, and only when someone can answer'
    }
    if ([regex]::Matches($Text, 'RemoveSettings :=').Count -ne 1) { $failures += 'Something else decides about the settings' }
    if ($person -notmatch "(?s)if RemoveSettings then\s+Args := ' -Settings';" -or [regex]::Matches($Text, "' -Settings'").Count -ne 1) {
        $failures += 'The settings can go without a yes'
    }
    # PowerShell has codes of its own for a script it can't run.
    if ($person -notmatch "(?s) then\s+ExitCode := -1;.*\n  if RemoveSettings and \(ExitCode <> 0\) and \(ExitCode <> SomethingStayed\) then\s+MsgBox\(CustomMessage\('SettingsStayed'\)" -or
        $Text -notmatch '(?m)^  SomethingStayed = 3;$') {
        $failures += 'The settings can stay after a yes, and nobody says so'
    }
    # As the person at the screen: the script does that, never the uninstaller itself.
    if ([regex]::Matches($person, '\bExec\w*\(').Count -ne 1 -or
        $person -notmatch "(?s)Exec\(ExpandConstant\('\{#WindowsPowerShell\}'\),\s+'[^']*-File `"' \+ ExpandConstant\('\{app\}\\scripts\\clean-up\.ps1'\)") {
        $failures += 'The app cleans up with the rights of the uninstaller'
    }

    # In this order: close the app, stop if it is still open, and only then take something away.
    $order = @('if not ClosedForGood(App, Renamed) then begin', 'Abort;', 'CleanUpForPerson(Renamed);', 'RemoveCamera;', 'RegDeleteValue(') |
        ForEach-Object { $steps.IndexOf($_) }
    if ($order -contains -1 -or (Compare-Object $order @($order | Sort-Object) -SyncWindow 0)) {
        $failures += 'The uninstaller changes something before the app is closed'
    }

    # The program has another name before what still runs is closed for the last time, so that an
    # agent can't start it again, and gets its own back when the uninstaller stops.
    if ($closed -notmatch '(?s)CloseApp\(App\);.*Renames\(App, Renamed\);\s+end;\s+if Result then\s+Result := not StillRuns\(Renamed\);' -or
        $runs -notmatch '(?s)while .*CloseApp\(FileName\);.*fmShareExclusive') {
        $failures += 'Somebody can start the program again while it is removed'
    }
    if ($closed -notmatch 'if not Result and not FileExists\(App\) and not Renames\(Renamed, App\) then') {
        $failures += 'The program keeps the wrong name when the uninstaller stops'
    }
    if ([regex]::Matches($closed, 'Result := True;').Count -ne 1 -or
        $closed -notmatch "(?s)\nbegin\n  Result := True;.*\n    Log\('The program could not get its name back\.'\);\nend;$" -or
        $runs -notmatch '(?s)fmShareExclusive\)\.Free;\s+Result := False;' -or [regex]::Matches($runs, 'Result := ').Count -ne 2) {
        $failures += 'The app counts as closed while it runs'
    }

    # What goes besides the files Setup put there: single files by name, and folders only when empty.
    # In a folder that somebody chose, another program's files stay.
    $deletes = @([regex]::Matches($Text, '\b(DeleteFile|DelTree|RemoveDir)\(.*') | ForEach-Object Value)
    $known = 'DeleteFile(Path) then begin', "RemoveDir(ExpandConstant('{app}'));",
        'DeleteFile(Renamed);', "DeleteFile(Other + '.exe');", "DeleteFile(Other + '.msg');", "DeleteFile(Other + '.dat');",
        'DeleteFile(FileName) then', "RemoveDir(ExpandConstant('{app}'));"
    if (Compare-Object $known $deletes -SyncWindow 0) { $failures += "The uninstaller deletes something else: $($deletes -join ' ')" }
    if ($others -notmatch "(?s)FindFirst\(ExpandConstant\('\{app\}\\unins\?\?\?\.dat'\).*if \(CompareText\(Other, Own\) <> 0\) and IsOurs\(Other \+ '\.dat'\) then begin\s+DeleteFile" -or
        $ours -notmatch "(?s)\nbegin\s+Result := LoadStringFromFile\(List, Text\);\s+if not Result then\s+exit;\s+Id := ExpandConstant\('\{#SetupSetting\(`"AppId`"\)\}'\);\s+if Length\(Text\) = 0 then\s+Result := InOwnFolder\s+else\s+Result := String\(Copy\(Text, 65, Length\(Id\) \+ 1\)\) = Id \+ #0;\s+end;$") {
        $failures += "Another program's uninstaller can go"
    }
    # Of the camera's DLLs, which only we name so, the registered one stays: Setup clears up after
    # an update, too. The uninstaller takes the registration away first.
    if ($cameraFiles -notmatch "(?s)FindFirst\(ExpandConstant\('\{app\}\\EternalMonitor-camera-\*\.dll'\), Found\).*if \(CompareText\(Found\.Name, Current\) <> 0\) and not DeleteFile\(Path\)" -or
        $camera -notmatch "(?s)RegDeleteKeyIncludingSubkeys\(HKLM64, '\{#CameraClass\}'\);\s+RemoveCameraFiles;" -or
        [regex]::Matches($camera + $cameraFiles, 'RegDelete').Count -ne 1) {
        $failures += "More than the camera's old files goes"
    }
    # Everybody's camera, and only ours: one that a program made and that runs our class. Before the
    # class goes, and never in Setup.
    if ($everybody -notmatch "(?s)if not RegQueryStringValue\(HKLM64, Camera, 'DeviceInstance', Device\) or\s+\(Pos\(MadeByProgram, Uppercase\(Device\)\) <> 1\) or .*?then\s+Continue;" -or
        $everybody -notmatch "(?s)'CustomCaptureSourceClsid', Runs\) and\s+\(CompareText\(Runs, ExtractFileName\('\{#CameraClass\}'\)\) = 0\) then begin\s+if not Exec\(ExpandConstant\('\{sysnative\}\\pnputil\.exe'\), '/remove-device `"' \+ Device \+ '`"'," -or
        [regex]::Matches($everybody, '\bExec\w*\(').Count -ne 1 -or
        !$Text.Contains("  MadeByProgram = 'SWD\VCAMDEVAPI\';`n")) {
        $failures += "Another program's camera can go"
    }
    if ($camera -notmatch "(?s)Exit;\s+RemoveCameraOfEverybody;\s+RegDeleteKeyIncludingSubkeys" -or
        [regex]::Matches($Text, 'RemoveCameraOfEverybody;').Count -ne 2) {
        $failures += 'The camera of another person stays, or goes at another time'
    }
    $listed = [regex]::Matches($Text, '(?ms)^\[(Uni|I)nstallDelete\]\n(.*?)(?=^\[)') | ForEach-Object { $_.Groups[2].Value -split '\n' } |
        Where-Object { $_ -and $_ -notmatch '^[;#]' }
    foreach ($line in $listed) {
        if ($line -notmatch '^Type: files; Name: "\{app\}\\[^*?]+"$' -and
            $line -notmatch '^Type: files; Name: "\{app\}\\((driver|scripts)\\)?is-\*\.tmp"; Check: InOwnFolder$' -and
            # The Start menu entry Setup made until 0.3.9.
            $line -cne 'Type: files; Name: "{group}\Quickstart (read me).lnk"' -and
            $line -notmatch '^Type: dirifempty; Name: "\{app\}(\\\w+)?"$') { $failures += "More goes than what Setup put there: $line" }
    }
    if ((Get-Routine $Text 'function InOwnFolder: Boolean;') -notmatch "Result := CompareText\(ExpandConstant\('\{app\}'\), ExpandConstant\('\{#SetupSetting\(`"DefaultDirName`"\)\}'\)\) = 0;") {
        $failures += "Setup's own folder is not told from another"
    }

    foreach ($section in 'InstallDelete', 'UninstallDelete') {
        if ($Text -notmatch "(?m)^\[$section\]\n(;.*\n)*Type: files; Name: `"\{app\}\\EternalMonitor-uninstall\.exe`"`$") {
            $failures += "The renamed program can stay behind ([$section])"
        }
    }

    # Setup, which also updates and repairs, has none of it.
    $rest = $Text
    foreach ($routine in $steps, $person, $closed, $rename, $camera, $cameraFiles) { $rest = $rest.Replace($routine, '') }
    if ($rest -match 'ClosedForGood\(|Renames\(|RenameFile\(') { $failures += 'Setup renames the program, too' }
    if ($rest -match 'RegDelete') { $failures += 'Setup takes something out of the registry' }
    if ($rest -match '\bRemoveCamera;') { $failures += 'Setup takes the camera away' }
    $written = [regex]::Matches($Text, '(?ms)^\[Registry\]\n(.*?)(?=^\[)') | ForEach-Object { $_.Groups[1].Value -split '\n' } |
        Where-Object { $_ -and $_ -notmatch '^[;#]' }
    foreach ($line in $written) {
        if (!$line.StartsWith('Root: HKLM64; Subkey: "{#StringChange(CameraClass, "{", "{{")}')) { $failures += "Setup writes more than the camera's class: $line" }
    }
    if ($rest -match 'CleanUpForPerson|--clean-up') { $failures += 'Setup cleans up, too' }
    $lines = @($rest -split "\n" | Where-Object { $_ -match 'clean-up\.ps1' })
    if ($lines.Count -ne 1 -or $lines[0] -notmatch '^Source: ') { $failures += 'Setup does more with clean-up.ps1 than install it' }
    if ($rest -match '\{(user)?(local)?appdata\}|credstore') { $failures += 'Setup touches the folders of a person' }
    $failures
}

$failures = @(Get-Failures $iss)
if ($failures) { throw "Uninstaller checks failed:`n  " + ($failures -join "`n  ") }

# Each broken copy must fail.
$broken = [ordered]@{
    'yes preselected' = $iss.Replace(' or MB_DEFBUTTON2', '')
    'asked in a silent run' = $iss.Replace(' and not UninstallSilent then', ' then')
    'settings always go' = $iss.Replace("  if RemoveSettings then`n    Args", "  if True then`n    Args")
    'yes by itself' = $iss.Replace("  if CurUninstallStep <> usUninstall then", "  RemoveSettings := True;`n  if CurUninstallStep <> usUninstall then")
    'goes on while the app is open' = $iss.Replace("    Abort;`n", '')
    'cleans up before the app is closed' = $iss.Replace("  if not ClosedForGood(", "  CleanUpForPerson(Renamed);`n  if not ClosedForGood(")
    'keeps its name while it is removed' = $iss.Replace("    Result := Result and Renames(App, Renamed);`n", '')
    'an agent that was faster stays open' = $iss.Replace("    if Tries mod AskAgain = 0 then`n      CloseApp(FileName);`n", '')
    'keeps the wrong name after stopping' = $iss.Replace(' and not Renames(Renamed, App) then', ' then')
    'the renamed program stays' = $iss.Replace("[UninstallDelete]`nType: files; Name: `"{app}\EternalMonitor-uninstall.exe`"`n", "[UninstallDelete]`n")
    'says closed although the app runs' = $iss.Replace("could not get its name back.');`n", "could not get its name back.');`n  Result := True;`n")
    'silent when the script cannot run' = $iss.Replace('(ExitCode <> 0) and (ExitCode <> SomethingStayed)', '(ExitCode = 2)')
    'takes a script that cannot run for the app' = $iss.Replace('SomethingStayed = 3;', 'SomethingStayed = 1;')
    'never says that settings stayed' = $iss.Replace("    MsgBox(CustomMessage('SettingsStayed'), mbInformation, MB_OK);`n", "    Log('');`n")
    'cleans up as administrator' = $iss.Replace("Exec(ExpandConstant('{#WindowsPowerShell}'),`n      '-NoProfile -ExecutionPolicy Bypass -File `"' + ExpandConstant('{app}\scripts\clean-up.ps1')", "Exec(App,`n      '--clean-up `"' + ExpandConstant('{app}\scripts\clean-up.ps1')")
    'every file of the folder goes' = $iss.Replace("'{app}\unins???.dat'", "'{app}\*.*'")
    "another program's uninstaller goes" = $iss.Replace(" and IsOurs(Other + '.dat') then", ' then')
    'an empty list counts as ours in any folder' = $iss.Replace("    Result := InOwnFolder`n", "    Result := True`n")
    "in Setup's own folder every list counts as ours" = $iss.Replace('  if Length(Text) = 0 then', '  if InOwnFolder then')
    'the whole folder goes' = $iss.Replace("Type: dirifempty; Name: `"{app}`"", "Type: filesandordirs; Name: `"{app}`"")
    'other Start menu entries go' = $iss.Replace('{group}\Quickstart (read me).lnk', '{group}\*.lnk')
    "another program's temporary files go" = $iss.Replace("Name: `"{app}\is-*.tmp`"; Check: InOwnFolder", "Name: `"{app}\is-*.tmp`"")
    'Setup deletes the key of the pairings' = $iss.Replace("procedure CurStepChanged(CurStep: TSetupStep);`nbegin", "procedure CurStepChanged(CurStep: TSetupStep);`nbegin`n  RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, 'Software\Classes\Local Settings\Software\EternalMonitor');")
    'Setup renames the program' = $iss.Replace("procedure CurStepChanged(CurStep: TSetupStep);`nbegin", "procedure CurStepChanged(CurStep: TSetupStep);`nbegin`n  ClosedForGood('', '');")
    'an update cleans up' = $iss.Replace("procedure CurStepChanged(CurStep: TSetupStep);`nbegin", "procedure CurStepChanged(CurStep: TSetupStep);`nbegin`n  CleanUpForPerson('');")
    'Setup starts the script' = $iss.Replace("[Run]`n", "[Run]`nFilename: `"powershell.exe`"; Parameters: `"-File clean-up.ps1`"`n")
    'the camera goes before the app is closed' = $iss.Replace("  if not ClosedForGood(", "  RemoveCamera;`n  if not ClosedForGood(")
    'the camera stays registered' = $iss.Replace("  CleanUpForPerson(Renamed);`n  RemoveCamera;`n", "  CleanUpForPerson(Renamed);`n")
    'an update takes the camera away' = $iss.Replace("  if not InstallBegan then`n    Exit;`n", "  if not InstallBegan then`n    Exit;`n  RemoveCamera;`n")
    "another person's camera stays" = $iss.Replace("  RemoveCameraOfEverybody;`n", '')
    'every camera of a program goes' = $iss.Replace("CompareText(Runs, ExtractFileName('{#CameraClass}')) = 0", "Runs <> ''")
    'a camera on a cable can go' = $iss.Replace("(Pos(MadeByProgram, Uppercase(Device)) <> 1) or ", '')
    'any software device counts' = $iss.Replace("'SWD\VCAMDEVAPI\'", "'SWD\'")
    "Setup takes everybody's camera" = $iss.Replace("procedure CurStepChanged(CurStep: TSetupStep);`nbegin", "procedure CurStepChanged(CurStep: TSetupStep);`nbegin`n  RemoveCameraOfEverybody;")
    "another program's DLL goes" = $iss.Replace('{app}\EternalMonitor-camera-*.dll', '{app}\*.dll')
    'the registered DLL goes' = $iss.Replace('if (CompareText(Found.Name, Current) <> 0) and not DeleteFile(Path)', 'if not DeleteFile(Path)')
    'Setup writes more into the registry' = $iss.Replace("[Registry]`n", "[Registry]`nRoot: HKCU; Subkey: `"Software\EternalMonitor`"; Flags: deletekey`n")
    'Setup deletes a folder' = $iss.Replace("[InstallDelete]`n", "[InstallDelete]`nType: filesandordirs; Name: `"{userappdata}\EternalMonitor`"`n")
}
foreach ($case in $broken.Keys) {
    if ($broken[$case] -ceq $iss) { throw "The '$case' copy is the real script; update this test" }
    if (!(Get-Failures $broken[$case])) { throw "The checks accept the '$case' copy" }
}
Write-Output "PASS: the uninstaller asks, stops while the app is open, takes only what is ours, and Setup runs none of it ($($broken.Count) broken copies rejected)"
