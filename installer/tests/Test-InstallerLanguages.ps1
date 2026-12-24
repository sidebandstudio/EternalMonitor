# Static checks for how Setup hands its language to the app: an interactive run writes the
# app's code for the chosen language to {app}\language.txt, a silent run (an in-app update)
# keeps the earlier file, and the uninstaller removes it. Nothing is compiled or installed.
# Setup's window can change its language, so every text it shows has to be there in all of them.
# The checks also run against broken copies of the script, which they must reject.
param([string]$IssPath)
$ErrorActionPreference = 'Stop'
$source = if ($IssPath) { $IssPath } else { Join-Path $PSScriptRoot '..\EternalMonitor.iss' }
# The script with its window and texts, each at the place it is included.
$iss = Get-Content -Raw -Encoding UTF8 $source
foreach ($part in 'texts.iss', 'window.iss') {
    $include = "#include `"$part`""
    if (!$iss.Contains($include)) { throw "Setup no longer includes $part" }
    $iss = $iss.Replace($include, (Get-Content -Raw -Encoding UTF8 (Join-Path (Split-Path $source) $part)))
}
$iss = $iss.Replace("`r`n", "`n")
# The host's language codes: one string file per language (see host/src/i18n/mod.rs).
$strings = Join-Path $PSScriptRoot '..\..\host\src\i18n\strings'
$codes = @(Get-ChildItem $strings -Filter '*.json' | ForEach-Object { $_.BaseName })
if ($codes.Count -ne 11) { throw "Expected the host's 11 languages in $strings, found $($codes.Count)" }

# The lines of one [Section], without those an #ifdef leaves out of some builds.
function Get-Section([string]$Text, [string]$Name) {
    $lines = @(); $inside = $false; $depth = 0
    foreach ($line in $Text -split "\r?\n") {
        if ($line -match '^\[(\w+)\]') { $inside = $Matches[1] -eq $Name; continue }
        if (!$inside) { continue }
        if ($line -match '^#if') { $depth++ } elseif ($line -match '^#endif') { $depth-- }
        elseif ($depth -eq 0) { $lines += $line }
    }
    $lines
}

function Get-Failures([string]$Text) {
    $failures = @()
    $code = [regex]::Match($Text, '(?s)procedure CurStepChanged\(CurStep: TSetupStep\);.*?\nend;').Value
    $write = [regex]::Match($code,
        "(?s)if (?<cond>[^;]*?) then\s+if not SaveStringToFile\(\s*ExpandConstant\('\{app\}\\language\.txt'\),\s*(?<value>[^,]+),")
    if (!$write.Success) {
        $failures += 'CurStepChanged does not write {app}\language.txt'
    } else {
        if ($write.Groups['cond'].Value -notmatch '\bnot WizardSilent\b') { $failures += 'A silent run overwrites language.txt' }
        if ($write.Groups['cond'].Value -notmatch '\bssPostInstall\b') { $failures += 'language.txt is not written after the files are installed' }
        if ($write.Groups['value'].Value -ne 'AppLanguageCode') { $failures += "language.txt holds $($write.Groups['value'].Value), not AppLanguageCode" }
    }
    # The language on the page, which can be another one than Setup started with.
    if ($Text -notmatch "(?s)function T\(const Name: String\): String;\s*begin\s*Result := CustomMessage\(Name \+ '_' \+ Language\);\s*end;" -or
        $Text -notmatch "(?s)function AppLanguageCode: String;\s*begin\s*Result := T\('AppLanguageCode'\);\s*end;") {
        $failures += 'AppLanguageCode is not the code of the language on the page'
    }
    if (!(Get-Section $Text 'UninstallDelete' | Where-Object { $_ -match '^Type: files; Name: "\{app\}\\language\.txt"' })) {
        $failures += 'The uninstaller does not remove language.txt in every build'
    }

    $languages = @(Get-Section $Text 'Languages' | Where-Object { $_ -match '^Name: "(\w+)";' } | ForEach-Object { ($_ -split '"')[1] })
    if ($languages.Count -ne 11) { $failures += "Setup has $($languages.Count) languages, not 11" }
    $messages = Get-Section $Text 'CustomMessages'
    $used = @()
    foreach ($language in $languages) {
        $values = @($messages | Where-Object { $_ -match "^AppLanguageCode_$language=" } | ForEach-Object { ($_ -split '=', 2)[1].Trim() })
        if ($values.Count -ne 1) { $failures += "$language defines AppLanguageCode $($values.Count) times"; continue }
        if ($codes -cnotcontains $values[0]) { $failures += "$language's AppLanguageCode $($values[0]) is not one of the host's codes" }
        $used += $values[0]
    }
    if (@($used | Select-Object -Unique).Count -ne $used.Count) { $failures += 'Two languages share an AppLanguageCode' }

    # Name_language=text: each text once in every language, none empty, with the same %1 and %2.
    $texts = @{}
    foreach ($line in $messages) {
        if ($line -notmatch '^(\w+)_([a-z]+)=(.*)$' -or $languages -cnotcontains $Matches[2]) { continue }
        $name = $Matches[1]; $language = $Matches[2]; $value = $Matches[3].Trim()
        if (!$texts.ContainsKey($name)) { $texts[$name] = @{} }
        if ($texts[$name].ContainsKey($language)) { $failures += "$name is there twice in $language" }
        if (!$value) { $failures += "$name is empty in $language" }
        $texts[$name][$language] = (@([regex]::Matches($value, '%\d') | ForEach-Object { $_.Value }) | Sort-Object) -join ' '
    }
    foreach ($name in $texts.Keys) {
        foreach ($language in $languages) {
            if (!$texts[$name].ContainsKey($language)) { $failures += "$name is missing in $language" }
            elseif ($texts[$name][$language] -cne $texts[$name]['english']) { $failures += "$name has other places to fill in in $language" }
        }
    }
    # The texts the window names. Doing puts one of these before Title, Line, Button and Work.
    $wanted = @([regex]::Matches($Text, "\bT\('(\w+)'\)|'((?:Problem|Step)[A-Z]\w+)'") | ForEach-Object { $_.Groups[1].Value + $_.Groups[2].Value })
    foreach ($does in 'Fresh', 'Update', 'Repair', 'Older') { $wanted += "${does}Line", "${does}Button", "${does}Work"; if ($does -ne 'Fresh') { $wanted += "${does}Title" } }
    foreach ($name in $wanted | Select-Object -Unique) { if (!$texts.ContainsKey($name)) { $failures += "The window's $name has no text" } }
    foreach ($name in $texts.Keys) { if (($wanted + 'AppLanguageCode', 'Shortcut') -cnotcontains $name) { $failures += "Nothing shows $name" } }
    $failures
}

$failures = @(Get-Failures $iss)
if ($failures) { throw "Language checks failed:`n  " + ($failures -join "`n  ") }

# Each broken copy must fail.
$broken = [ordered]@{
    'silent run writes' = $iss.Replace(' and not WizardSilent then', ' then')
    'fixed code' = $iss.Replace("        AppLanguageCode, False)", "        'en', False)")
    'language Setup started with' = $iss.Replace("CustomMessage(Name + '_' + Language)", "CustomMessage(Name + '_' + ActiveLanguage)")
    'not removed' = $iss.Replace('Type: files; Name: "{app}\language.txt"', '')
    'removed only with the driver' = $iss.Replace("[UninstallDelete]`n", "[UninstallDelete]`n#ifdef IncludeDriver`n").Replace("[UninstallDelete]`r`n", "[UninstallDelete]`r`n#ifdef IncludeDriver`r`n")
    'unknown code' = $iss.Replace('AppLanguageCode_german=de', 'AppLanguageCode_german=de-DE')
    'missing code' = $iss.Replace('AppLanguageCode_korean=ko', '')
    'case differs' = $iss.Replace('AppLanguageCode_chinesesimplified=zh-Hans', 'AppLanguageCode_chinesesimplified=zh-hans')
    'text missing in one language' = [regex]::Replace($iss, '(?m)^DoneLine_hindi=.*\n', '')
    'text missing in all' = [regex]::Replace($iss, '(?m)^DoneLine_.*\n', '')
    'version missing in one text' = [regex]::Replace($iss, '(?m)^(OlderWork_russian=.*)%1', '$1')
}
foreach ($case in $broken.Keys) {
    if ($broken[$case] -ceq $iss) { throw "The '$case' copy is the real script; update this test" }
    if (!@(Get-Failures $broken[$case])) { throw "The checks pass a broken script: $case" }
}
Write-Output "PASS: guarded language.txt write, uninstall removal, 11 language codes ($($codes -join ', ')), every text in all of them, $($broken.Count) broken copies rejected"
