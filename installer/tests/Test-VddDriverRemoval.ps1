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
    try { & "$root\scripts\$Script" @Arguments 2>&1 | Out-String } catch { "threw: $($_.Exception.Message)" }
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
function New-Updated { Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Invoke-Step 'vdd-driver-repair.ps1' @{Update=$true} | Out-Null }

try {
    # Another app's driver: nothing goes but a marker that no longer counts.
    Reset-PC; Add-Vdd 'oem33.inf' 22 | Out-Null; Remove-Item $markerFile
    Expect 'not ours' "[$d1] oem33 oem77 marker=False settings=False step=" '' { !$global:EMPC.Calls }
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
    Invoke-Step 'vdd-driver-repair.ps1' | Out-Null
    Expect 'own install over others'' files' '[] oem50 oem77 marker=False settings=True step=' '' { $global:EMPC.VddPath -eq 'D:\Gone' -and [IO.File]::ReadAllText($settings) -eq 'mine' }
    # Another app's device on the very same package stays, on or off, and so does the package.
    foreach ($problem in 0, 22) {
        New-OwnInstall; Add-Vdd 'oem50.inf' $problem | Out-Null
        Expect "own install beside another app's device, code $problem" "[$d2] oem50 oem77 marker=False settings=False step=" '' { (Saved).Packages -contains $bundledHash }
    }
    # Another app's setup took over since: its device has the id of ours.
    New-OwnInstall; Set-Vdd $d1 Inf 'oem33.inf'; Copy-Item $inf "$store\oem33.inf"; $global:EMPC.Registration = [pscustomobject]@{InstallLocation=$vendorFolder; DisplayVersion='25.05.03'}
    Expect 'own install, then another app''s' "[$d1] oem33 oem77 marker=False settings=False step="

    # An install up to 0.3.8, updated: the vendor's uninstaller removes the device, its folder and a
    # package, whichever, and the one Setup added goes too.
    foreach ($deleted in 'oem33.inf', 'oem50.inf') {
        New-Updated; $global:EMPC.VendorDeletes = $deleted
        Expect "updated install, vendor deletes $deleted" "[] $(if ($deleted -eq 'oem50.inf') { 'oem33 ' })oem77 marker=False settings=False step=" '' { !(Test-Path $recordPath) }
    }

    # What Windows keeps is known to the next Setup, even when an uninstall log from before 0.3.9
    # deletes the marker afterwards.
    foreach ($logged in $false, $true) {
        New-OwnInstall; $global:EMPC.Sticky = @($d1)
        Expect "device stays, marker deleted $logged" "[$d1] oem50 oem77 marker=True settings=False step=install"
        if ($logged) { Remove-Item $markerFile }
        $global:EMPC.Sticky = @(); Expect-NextSetup "device stays, marker deleted $logged" "remove $d1, add, install new"
        New-Updated; $global:EMPC.VendorExit = 1
        Expect "vendor's uninstaller fails, marker deleted $logged" "[$d1] oem33 oem50 oem77 marker=True settings=False step=install" 'uninstall failed with exit 1'
        if ($logged) { Remove-Item $markerFile }
        Expect-NextSetup "vendor's uninstaller fails, marker deleted $logged" ''
        New-Updated; Remove-Item "$vendorFolder\unins000.exe"
        Expect "vendor's uninstaller missing, marker deleted $logged" "[$d1] oem33 oem50 oem77 marker=True settings=False step=install" 'uninstaller is missing'
        if ($logged) { Remove-Item $markerFile }
        Expect-NextSetup "vendor's uninstaller missing, marker deleted $logged" ''
    }
    # Another app's vendor install since then is not ours to uninstall.
    New-OwnInstall; $global:EMPC.Sticky = @($d1); Invoke-Step 'vdd-driver-remove.ps1' | Out-Null; $global:EMPC.Sticky = @()
    Copy-Item $inf "$store\oem33.inf"; Set-Vdd $d1 Inf 'oem33.inf'; $global:EMPC.Registration = [pscustomobject]@{InstallLocation=$vendorFolder; DisplayVersion='25.05.03'}
    Expect 'device stays, then another app''s vendor install' "[$d1] oem33 oem77 marker=False settings=False step=" '' { $global:EMPC.Calls -notcontains 'vendor uninstall' }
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
            Restore-PC $pc; Expect "$at, again" '[] oem77 marker=False settings=False step='
        }
    }

    if ($failures) { throw "Removal checks failed:`n  " + ($failures -join "`n  ") }
    Write-Output 'PASS: another app''s driver, own install, files, settings, VDDPATH, package and device of others kept, another app took over, updated install, device or package or vendor uninstaller that fails known to the next Setup, stopped before every step'
} finally {
    Remove-Scratch $windir
}
