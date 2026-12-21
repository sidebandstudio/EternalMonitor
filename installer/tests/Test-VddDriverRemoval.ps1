# Pure script checks for the uninstall step: PnP, the registry, the driver store and the vendor's
# uninstaller are replaced in this process, and the script runs from a scratch copy.
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:TEMP ('em-driver-removal-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force "$root\scripts","$root\driver","$root\vendor","$root\windows\INF" | Out-Null
$windir = $env:windir
$env:windir = "$root\windows"
$store = "$root\windows\INF"
Copy-Item (Join-Path $PSScriptRoot '..\scripts\vdd-driver-remove.ps1') "$root\scripts\vdd-driver-remove.ps1"
[IO.File]::WriteAllText("$root\scripts\vdd-device.ps1", [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\scripts\vdd-device.ps1')) + @'

$settingsFolder = Join-Path $PSScriptRoot '..\settings'
function Remove-RootDevice([string]$Id) { $global:EMTestDevices = @($global:EMTestDevices | Where-Object InstanceId -ne $Id) }
'@)
$marker = "$root\driver\installed-by-eternalmonitor.txt"
$exe = "$root\vendor\unins000.exe"
[IO.File]::WriteAllText("$root\driver\MttVDD.inf", 'MttVDD 26.12.3')
function Reset-Fixture {
    [IO.File]::WriteAllText($exe, 'test fixture; never executed')
    [IO.File]::WriteAllText("$root\vendor\MttVDD.inf", 'MttVDD 25.05.03')
    [IO.File]::WriteAllText("$store\oem33.inf", 'MttVDD 25.05.03')
    [IO.File]::WriteAllText("$store\oem50.inf", 'MttVDD 26.12.3')
    [IO.File]::WriteAllText("$store\oem77.inf", 'another package')
    New-Item -ItemType Directory -Force "$root\settings\Logs" | Out-Null
    foreach ($file in 'vdd_settings.xml', 'vdd_settings.xml.bak-20261221', 'Logs\log_2026-12-21.txt') { [IO.File]::WriteAllText("$root\settings\$file", 'x') }
    $global:EMTestRegistration = [pscustomobject]@{InstallLocation="$root\vendor";DisplayVersion='25.05.03'}
    $global:EMTestCalls = 0; $global:EMTestExit = 0
    $global:EMTestDevices = @([pscustomobject]@{InstanceId='PCI\GPU';HardwareID=@('PCI\GPU');Class='Display';Inf='oem1.inf'})
    Add-Vdd 'ROOT\DISPLAY\0001' 'oem50.inf'
}
function Add-Vdd($Id, $Inf) { $global:EMTestDevices += [pscustomobject]@{InstanceId=$Id;HardwareID=@('Root\MttVDD');Class='Display';Inf=$Inf} }
function Get-PnpDevice { $global:EMTestDevices }
function Get-PnpDeviceProperty { param($InstanceId, $KeyName) [pscustomobject]@{Data=($global:EMTestDevices | Where-Object InstanceId -eq $InstanceId).Inf} }
function Get-ItemProperty { [CmdletBinding()] param([string[]]$Path) $global:EMTestRegistration }
# The vendor's uninstaller removes every device with the hardware id and its own folder.
function Start-Process {
    [CmdletBinding()] param([string]$FilePath,[string]$ArgumentList,[switch]$PassThru,[switch]$Wait)
    if ($FilePath -ne $exe -or $ArgumentList -notmatch '/NORESTART' -or !$Wait) { throw 'Unexpected uninstall invocation' }
    $global:EMTestCalls++
    if (!$global:EMTestExit) {
        Remove-Item "$root\vendor\MttVDD.inf", $exe
        $global:EMTestDevices = @($global:EMTestDevices | Where-Object { $_.HardwareID -notcontains 'Root\MttVDD' })
    }
    [pscustomobject]@{ExitCode=$global:EMTestExit}
}
function global:pnputil.exe {
    if ($args[0] -ne '/delete-driver' -or $args.Count -ne 2) { throw "Unexpected pnputil $args" }
    if ($global:EMTestDevices.Inf -contains $args[1]) { $global:LASTEXITCODE = 5; return }
    $global:LASTEXITCODE = 0
    Remove-Item "$store\$($args[1])"
}
# The packages, driver devices and settings files left, and the vendor uninstaller's runs.
function Left {
    $devices = @($global:EMTestDevices | Where-Object { $_.HardwareID -contains 'Root\MttVDD' }).InstanceId -join ','
    "$((Get-ChildItem $store).BaseName -join ',') [$devices] $(@(Get-ChildItem "$root\settings" -Recurse -File -ErrorAction SilentlyContinue).Count) $($global:EMTestCalls)"
}
function Expect([string]$Case, [string]$Want, [string]$Failure) {
    $threw = $null
    try { & "$root\scripts\vdd-driver-remove.ps1" | Out-Null } catch { $threw = $_.Exception.Message }
    if ((Left) -ne $Want -or "$threw" -notlike "*$Failure*" -or (!$Failure -and $threw)) { throw "$Case`: left '$(Left)' (want '$Want'), error '$threw' (want '$Failure')" }
}
$all = 'oem33,oem50,oem77 [ROOT\DISPLAY\0001] 3 0'
try {
    Reset-Fixture; Expect 'preexisting' $all
    [IO.File]::WriteAllText($marker, $exe + "`r`nolder-version")
    Expect 'changed' $all
    # The vendor's setup ran after Setup's own install: another app has the driver now.
    [IO.File]::WriteAllText($marker, 'EternalMonitor')
    Expect 'own install, then a vendor install' $all
    # The vendor's uninstaller leaves both packages behind; the settings folder is its own.
    [IO.File]::WriteAllText($marker, $exe + "`r`n25.05.03")
    Expect 'vendor install' 'oem77 [] 3 1'
    Reset-Fixture; $global:EMTestExit = 1
    Expect 'vendor uninstaller fails' 'oem33,oem50,oem77 [ROOT\DISPLAY\0001] 3 1' 'uninstall failed with exit 1'
    Reset-Fixture; Remove-Item $exe
    Expect 'vendor uninstaller missing' $all 'uninstaller is missing'
    # Setup's own install: its device, one without a driver, its package and its settings go.
    [IO.File]::WriteAllText($marker, 'EternalMonitor')
    Reset-Fixture; $global:EMTestRegistration = $null; Add-Vdd 'ROOT\DISPLAY\0002' $null
    Expect 'own install' 'oem33,oem77 [] 0 0'
    if (Test-Path "$root\settings") { throw 'The empty settings folder stayed' }
    # Another app's device on its own package stays, as does a file nobody here wrote.
    Reset-Fixture; $global:EMTestRegistration = $null; Add-Vdd 'ROOT\DISPLAY\0002' 'oem77.inf'; [IO.File]::WriteAllText("$root\settings\user_edid.bin", 'x')
    Expect 'own install beside another app''s device' 'oem33,oem77 [ROOT\DISPLAY\0002] 1 0'
    Write-Output 'PASS: preexisting, changed, own install then a vendor one, vendor install with both packages, vendor uninstaller failing and missing, own install, another device and file kept'
} finally {
    $env:windir = $windir
    Remove-Item $root -Recurse -Force
    Remove-Item function:global:pnputil.exe -ErrorAction SilentlyContinue
}
