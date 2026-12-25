# Pure script checks for the uninstall step: it removes what EternalMonitor's Setup added and nothing
# else, and what Windows keeps is known to the next Setup. The PC is a fake one (VddFakes.ps1): nothing
# is installed or removed. -ScriptsPath tests another version's scripts.
param([string]$ScriptsPath)
$ErrorActionPreference = 'Stop'
if (!$ScriptsPath) { $ScriptsPath = Join-Path $PSScriptRoot '..\scripts' }
$root = Join-Path $env:TEMP ('em-driver-removal-test-' + [guid]::NewGuid().ToString('N'))
. (Join-Path $PSScriptRoot 'VddFakes.ps1')
New-Scratch $ScriptsPath
$windir = $env:windir
$env:windir = "$root\windows"
$bundledHash = (Get-FileHash $bundledFile).Hash

$failures = @()
function Invoke-Step([string]$Script, [hashtable]$Arguments = @{}) {
    $global:EMPC.Calls = @()
    try { $(if ($Script -eq 'vdd-driver-repair.ps1') { Invoke-DriverStep $Arguments } else { & "$root\scripts\$Script" @Arguments }) *>&1 | Out-String } catch { "threw: $($_.Exception.Message)" }
}
# The devices, packages, marker and files left, and the unfinished step.
function Left {
    "[$((Get-Vdd).InstanceId -join ',')] $(Stored) marker=$(Test-Path $markerFile) settings=$(Test-Path $settings) step=$((Saved).Step)"
}
function Expect([string]$Case, [string]$Want, [string]$Failure, [scriptblock]$State = { $true }) {
    $said = Invoke-Step 'vdd-driver-remove.ps1'
    $threw = if ($said -like 'threw: *') { $said }
    if ((Left) -ne $Want -or "$threw" -notlike "*$Failure*" -or (!$Failure -and $threw) -or !(& $State)) {
        $script:failures += "$Case`: left '$(Left)' (want '$Want'), error '$threw' (want '$Failure'), ran $($global:EMPC.Calls -join ', '), record $(if (Test-Path $recordPath) { [IO.File]::ReadAllText($recordPath) -replace '\s+', ' ' }), said $($said -replace '\s+', ' ')"
    }
}
# The next Setup leaves one working device and nothing unfinished.
function Expect-NextSetup([string]$Case, [string]$Calls = '*') {
    $said = Invoke-Step 'vdd-driver-repair.ps1'
    if (@(Get-Vdd).Count -ne 1 -or @(Working).Count -ne 1 -or (Saved).Step -or !(Test-Path $markerFile) -or ($Calls -ne '*' -and ($global:EMPC.Calls -join ', ') -ne $Calls)) {
        $script:failures += "$Case, next Setup: devices $(Show-Vdd), ran $($global:EMPC.Calls -join ', ') (want $Calls), marker $(Test-Path $markerFile), record $(if (Test-Path $recordPath) { [IO.File]::ReadAllText($recordPath) -replace '\s+', ' ' }), said $($said -replace '\s+', ' ')"
    }
}
# What Setup leaves on a new PC, and on one it updated.
function New-OwnInstall { Reset-NewPC; Invoke-Step 'vdd-driver-repair.ps1' | Out-Null; foreach ($device in Working) { $device.Problem = 22 } }
function New-Updated { Reset-PC; Set-Note 2; Add-Vdd 'oem33.inf' 22 | Out-Null; Invoke-Step 'vdd-driver-repair.ps1' @{Update=$true} | Out-Null }
# What is left of the vendor's install: its files and shortcuts, and whether it is registered.
function Vendor {
    $files = @(Get-ChildItem $vendorFolder, "$root\shortcuts" -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object Name)
    "$($files -join ',') registered=$([bool]$global:EMPC.Registration)"
}
# Another folder, which a link in the driver's folders can point to.
$elsewhere = "$root\elsewhere"
function New-Link([string]$Path, [string]$Type) {
    if (Test-Path $Path) { Remove-Item $Path -Recurse -Force }
    New-Item -ItemType $Type $Path -Target $elsewhere | Out-Null
}
function Remove-Link([string]$Path) { if (Test-Path $Path) { (Get-Item $Path).Delete() } }
function Elsewhere { @(Get-ChildItem $elsewhere -Recurse -File | ForEach-Object Name) -join ',' }
$skipped = @()

try {
    # Another app's driver: nothing goes but a marker that no longer counts.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Remove-Item $markerFile; $allVendor = Vendor
    Expect 'not ours' "[$d1] oem33 oem77 marker=False settings=False step=" '' { !$global:EMPC.Calls -and (Vendor) -eq $allVendor }
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; [IO.File]::WriteAllText($markerFile, "$vendorFolder\unins000.exe`r`nolder-version")
    Expect 'changed since' "[$d1] oem33 oem77 marker=False settings=False step="

    # Setup's own install: its device, package and settings go. VDDPATH is what it was.
    New-OwnInstall
    Expect 'own install' '[] oem77 marker=False settings=False step=' '' { !(Test-Path $recordPath) -and !(Test-Path "$root\settings") }
    # Files the app and the driver wrote go with settings Setup made, but not a file nobody here wrote.
    New-OwnInstall; New-Item -ItemType Directory "$root\settings\Logs" | Out-Null
    foreach ($file in 'vdd_settings.xml.bak-20261221', 'Logs\log_2026-12-21.txt', 'user_edid.bin') { [IO.File]::WriteAllText("$root\settings\$file", 'x') }
    Expect 'own install, other files' '[] oem77 marker=False settings=False step=' '' { (Get-ChildItem "$root\settings" -Recurse).Name -join ',' -eq 'user_edid.bin' }
    # What was there before Setup stays: settings, VDDPATH, and a package another app added.
    Reset-NewPC; New-Item -ItemType Directory "$root\settings" | Out-Null; [IO.File]::WriteAllText($settings, 'mine')
    $global:EMPC.VddPath = 'D:\Gone'; Copy-Item $bundledFile "$store\oem50.inf"
    Invoke-Step 'vdd-driver-repair.ps1' | Out-Null; Set-Note 1
    Expect 'own install over others'' files' '[] oem50 oem77 marker=False settings=True step=' '' { !(Test-Path $noteFile) -and $global:EMPC.VddPath -eq 'D:\Gone' -and [IO.File]::ReadAllText($settings) -eq 'mine' }
    # Another app's device on the very same package stays, on or off, and so does the package.
    foreach ($problem in 0, 22) {
        New-OwnInstall; Add-Vdd 'oem50.inf' $problem | Out-Null
        Expect "own install beside another app's device, code $problem" "[$d2] oem50 oem77 marker=False settings=False step=" '' { (Saved).Packages -contains $bundledHash }
    }
    # Another app's setup took over since: its device has the id of ours.
    # It uses the settings and set VDDPATH.
    Reset-NewPC; $global:EMPC.VddPath = 'D:\Gone'; Invoke-Step 'vdd-driver-repair.ps1' | Out-Null; $global:EMPC.VddPath = $vendorFolder
    Set-Vdd $d1 Inf 'oem33.inf'; Copy-Item $inf "$store\oem33.inf"; $global:EMPC.Registration = [pscustomobject]@{InstallLocation=$vendorFolder; DisplayVersion='25.05.03'}
    Expect 'own install, then another app''s' "[$d1] oem33 oem77 marker=False settings=True step=" '' { $global:EMPC.VddPath -eq $vendorFolder }

    # An install up to 0.3.8, updated or not: Uninstall removes its device, both packages, the settings,
    # the vendor's files by name, its shortcuts and its entry in Windows' list of apps itself, and starts
    # no program. A file someone else put there stays, and so do another app's devices.
    foreach ($updated in $false, $true) {
        if ($updated) { New-Updated } else { Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null }
        $other = Add-Vdd 'oem77.inf' 22
        New-Item -ItemType Directory -Force "$root\settings" | Out-Null; [IO.File]::WriteAllText($settings, 'vendor')
        [IO.File]::WriteAllText("$vendorFolder\notes.txt", 'someone else''s')
        Expect "install up to 0.3.8, updated $updated" "[$other] oem77 marker=False settings=False step=" '' {
            (Vendor) -eq 'notes.txt registered=False' -and !(Test-Path "$root\settings") -and !(Test-Path "$root\shortcuts") -and !(Test-Path $recordPath) }
        Remove-Item "$vendorFolder\notes.txt" -ErrorAction SilentlyContinue
    }
    # Another app's device on the package Setup ships stays, and so does that package.
    New-Updated; $other = Add-Vdd 'oem50.inf' 22
    Expect 'updated install beside another app''s device' "[$other] oem50 oem77 marker=False settings=False step=" '' { (Vendor) -eq ' registered=False' -and (Saved).Packages -contains $bundledHash }

    # A file another program uses stays, and everything else goes.
    foreach ($busy in 'ControlApp\VDDControl.exe', 'uninstall.bat', 'unins000.exe') {
        New-Updated; $open = [IO.File]::Open("$vendorFolder\$busy", 'Open', 'Read', 'None')
        try { Expect "updated install, $busy in use" '[] oem77 marker=False settings=False step=' '' { (Vendor) -eq "$(Split-Path $busy -Leaf) registered=False" -and !(Test-Path $recordPath) } } finally { $open.Dispose() }
        Remove-Item "$vendorFolder\$busy" -ErrorAction SilentlyContinue
    }
    New-OwnInstall; New-Item -ItemType Directory "$root\settings\Logs" | Out-Null; [IO.File]::WriteAllText("$root\settings\Logs\log_1.txt", 'x')
    $open = [IO.File]::Open("$root\settings\Logs\log_1.txt", 'Open', 'Read', 'None')
    try { Expect 'own install, a log in use' '[] oem77 marker=False settings=False step=' '' { !(Test-Path $recordPath) } } finally { $open.Dispose() }

    # A folder Setup works in cannot be moved meanwhile, and is not one a link leads to.
    $folders = & {
        . "$root\scripts\vdd-device.ps1"
        New-Item -ItemType Directory "$root\hold\inner" | Out-Null
        $file = Enter-Folder "$root\hold\inner"
        "opened=$([bool]$file)"
        foreach ($folder in 'hold\inner', 'hold') { try { [IO.Directory]::Move("$root\$folder", "$root\moved"); "$folder moved" } catch { "$folder stays" } }
        if ($file) { $file.Dispose() }
        "left=$(@(Get-ChildItem "$root\hold" -Recurse -File).Count)"
        New-Item -ItemType Junction "$root\way" -Target "$root\hold" | Out-Null
        foreach ($folder in 'way', 'way\inner') { "$folder=$([bool](Enter-Folder "$root\$folder"))" }
        "none=$([bool](Enter-Folder "$root\nowhere"))"
    }
    Remove-Link "$root\way"
    if (($folders -join ' ') -ne 'opened=True hold\inner stays hold stays left=0 way=False way\inner=False none=False') { $failures += "Holding a folder: $($folders -join ' ')" }

    # Links in the driver's folders: nothing they point to goes.
    New-Item -ItemType Directory "$elsewhere\Logs" | Out-Null
    foreach ($file in @('vdd_settings.xml', 'Logs\log_1.txt') + $vendorFiles) { [IO.File]::WriteAllText("$elsewhere\$(if ($file -like 'Logs\*') { $file } else { Split-Path $file -Leaf })", 'x') }
    $all = Elsewhere
    New-OwnInstall; New-Link "$root\settings" Junction
    Expect 'own install, settings folder is a link' '[] oem77 marker=False settings=True step=' '' { (Elsewhere) -eq $all }
    Remove-Link "$root\settings"
    New-Updated; New-Link $vendorFolder Junction; New-Link "$root\shortcuts" Junction
    Expect 'updated install, vendor folders are links' '[] oem77 marker=False settings=False step=' '' { (Elsewhere) -eq $all -and !$global:EMPC.Registration }
    Remove-Link $vendorFolder; Remove-Link "$root\shortcuts"
    New-OwnInstall
    try { New-Item -ItemType SymbolicLink "$root\settings\vdd_settings.xml.bak-1" -Target "$elsewhere\vdd_settings.xml" | Out-Null } catch { $skipped += 'a file that is a link: Windows lets only an administrator make one' }
    if (Test-Path "$root\settings\vdd_settings.xml.bak-1") {
        Expect 'own install, a settings file is a link' '[] oem77 marker=False settings=False step=' '' { (Elsewhere) -eq $all -and (Test-Path "$root\settings\vdd_settings.xml.bak-1") }
        Remove-Item "$root\settings\vdd_settings.xml.bak-1" -ErrorAction SilentlyContinue
    }

    # What Windows keeps is known to the next Setup, even when an uninstall log from before 0.3.9
    # deletes the marker afterwards.
    foreach ($logged in $false, $true) {
        New-OwnInstall; $global:EMPC.Sticky = @($d1)
        Expect "device stays, marker deleted $logged" "[$d1] oem50 oem77 marker=True settings=False step=install"
        if ($logged) { Remove-Item $markerFile }
        $global:EMPC.Sticky = @(); Expect-NextSetup "device stays, marker deleted $logged" "remove $d1, add, install new"
        New-Updated; $global:EMPC.Sticky = @($d1)
        Expect "updated install, device stays, marker deleted $logged" "[$d1] oem50 oem77 marker=True settings=False step=install"
        if ($logged) { Remove-Item $markerFile }
        $global:EMPC.Sticky = @(); Expect-NextSetup "updated install, device stays, marker deleted $logged" "remove $d1, add, install new"
    }
    # An update that stopped half way and an uninstall after it: nothing names the device any more, so
    # what is left of the record is only what Windows kept.
    New-Updated; $record = Saved; $record.Step = 'update'; $record.Device = $d1; [IO.File]::WriteAllText($recordPath, ($record | ConvertTo-Json))
    Expect 'unfinished update, uninstalled' '[] oem77 marker=False settings=False step=' '' { !(Test-Path $recordPath) }
    # Another app's vendor install since then is not ours to uninstall.
    New-OwnInstall; $global:EMPC.Sticky = @($d1); Invoke-Step 'vdd-driver-remove.ps1' | Out-Null; $global:EMPC.Sticky = @()
    Copy-Item $inf "$store\oem33.inf"; Set-Vdd $d1 Inf 'oem33.inf'; $global:EMPC.Registration = [pscustomobject]@{InstallLocation=$vendorFolder; DisplayVersion='25.05.03'}
    Expect 'device stays, then another app''s vendor install' "[$d1] oem33 oem77 marker=False settings=False step=" '' { $global:EMPC.Calls -notcontains 'unregister' -and (Vendor) -eq $allVendor }
    New-OwnInstall; $global:EMPC.Delete = 5
    Expect 'package stays' '[] oem50 oem77 marker=False settings=False step=' '' { (Saved).Packages -contains $bundledHash }
    $global:EMPC.Delete = 0; Expect-NextSetup 'package stays' 'add, install new'
    Expect 'package stays, uninstalled later' '[] oem77 marker=False settings=False step='

    # Stopped before any step: the next uninstall finishes, and so does the next Setup.
    foreach ($kind in 'own', 'updated') {
        if ($kind -eq 'own') { New-OwnInstall } else { New-Updated }
        $stopped = @(Get-StoppedPCs 'vdd-driver-remove.ps1' @{} 16)
        if ($stopped.Count -lt 5) { $failures += "The uninstall of an $kind install stopped at only $($stopped.Count) steps: update this test" }
        foreach ($pc in $stopped) {
            $at = "$kind install, uninstall stopped before step $($pc.Split('-')[-1])"
            Restore-PC $pc; Expect-NextSetup $at
            Restore-PC $pc; Expect "$at, again" '[] oem77 marker=False settings=False step=' '' { $kind -eq 'own' -or (Vendor) -eq ' registered=False' }
        }
    }

    if ($failures) { throw "Removal checks failed:`n  " + ($failures -join "`n  ") }
    foreach ($case in $skipped) { Write-Output "SKIPPED: $case" }
    Write-Output 'PASS: another app''s driver, own install, files, settings, VDDPATH, package and device of others kept, another app took over, files in use, folders held in place, install up to 0.3.8 removed without its uninstaller, links, device or package that stays known to the next Setup, stopped before every step'
} finally {
    Remove-Scratch $windir
}
