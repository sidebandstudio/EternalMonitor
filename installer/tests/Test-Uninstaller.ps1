# Static checks for the uninstaller: it asks before anything is removed, with No preselected and
# never in a silent run; it stops before its first change while the app is open; and Setup never
# runs any of it, so an update or a repair loses no settings. Nothing is compiled or installed.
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
    if (!$steps -or !$person) { return @('The uninstaller has no steps of its own') }

    if ($steps -notmatch "(?s)if \(CurUninstallStep = usAppMutexCheck\) and not UninstallSilent then\s+RemoveSettings := MsgBox\(CustomMessage\('RemoveSettings'\), mbConfirmation,\s+MB_YESNO or MB_DEFBUTTON2\) = IDYES;") {
        $failures += 'The question is not asked first, with No preselected, and only when someone can answer'
    }
    if ([regex]::Matches($Text, 'RemoveSettings :=').Count -ne 1) { $failures += 'Something else decides about the settings' }
    if ($person -notmatch "(?s)if RemoveSettings then\s+Args := ' -Settings';" -or [regex]::Matches($Text, "' -Settings'").Count -ne 1) {
        $failures += 'The settings can go without a yes'
    }

    # In this order: close the app, stop if it is still open, and only then take something away.
    $order = @("CloseApp(App);", 'if StillRuns(App) then begin', 'Abort;', 'CleanUpForPerson(App);', 'RegDeleteValue(') |
        ForEach-Object { $steps.IndexOf($_) }
    if ($order -contains -1 -or (Compare-Object $order @($order | Sort-Object) -SyncWindow 0)) {
        $failures += 'The uninstaller changes something before the app is closed'
    }

    # Setup, which also updates and repairs, has none of it.
    $rest = $Text
    foreach ($routine in $steps, $person) { $rest = $rest.Replace($routine, '') }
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
    'cleans up before the app is closed' = $iss.Replace("  CloseApp(App);`n", "  CleanUpForPerson(App);`n  CloseApp(App);`n")
    'an update cleans up' = $iss.Replace("procedure CurStepChanged(CurStep: TSetupStep);`nbegin", "procedure CurStepChanged(CurStep: TSetupStep);`nbegin`n  CleanUpForPerson('');")
    'Setup starts the script' = $iss.Replace("[Run]`n", "[Run]`nFilename: `"powershell.exe`"; Parameters: `"-File clean-up.ps1`"`n")
    'Setup deletes a folder' = $iss.Replace("[UninstallDelete]`n", "[InstallDelete]`nType: filesandordirs; Name: `"{userappdata}\EternalMonitor`"`n[UninstallDelete]`n")
}
foreach ($case in $broken.Keys) {
    if ($broken[$case] -ceq $iss) { throw "The '$case' copy is the real script; update this test" }
    if (!(Get-Failures $broken[$case])) { throw "The checks accept the '$case' copy" }
}
Write-Output "PASS: the uninstaller asks, stops while the app is open, and Setup runs none of it ($($broken.Count) broken copies rejected)"
