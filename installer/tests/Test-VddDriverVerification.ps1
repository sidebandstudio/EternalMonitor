$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '..\scripts\vdd-driver-verify.ps1'
$global:EMVddFixture = @()
function Get-PnpDevice {
    [CmdletBinding()] param([string]$Class,[switch]$PresentOnly)
    if ($Class -ne 'Display' -or !$PresentOnly) { throw 'Must query present display devices' }
    $global:EMVddFixture
}
function Get-PnpDeviceProperty {
    [CmdletBinding()] param([string]$InstanceId,[string]$KeyName)
    $device = $global:EMVddFixture | Where-Object { $_.InstanceId -eq $InstanceId }
    if ($device.Vanished) { throw "No device $InstanceId" }
    $value = switch ($KeyName) {
        'DEVPKEY_Device_HardwareIds' { $device.HardwareIds }
        'DEVPKEY_Device_DriverInfPath' { $device.Inf }
        'DEVPKEY_Device_DriverVersion' { $device.Version }
        default { throw "Unexpected property $KeyName" }
    }
    [pscustomobject]@{Data=$value}
}
function Expect-Failure([string]$Message, [string]$Kept) {
    $failure = $null
    try { if ($Kept) { & $script -KeptPath $Kept } else { & $script } } catch { $failure = $_.Exception.Message }
    if (!$failure -or $failure -notlike "*$Message*") { throw "Expected '$Message', got '$failure'" }
}
$gpu = [pscustomobject]@{InstanceId='PCI\GPU';HardwareIds=@('PCI\GPU');Inf='oem1.inf';Version='1.0';Problem=0}
$vdd = [pscustomobject]@{InstanceId='ROOT\DISPLAY\0002';HardwareIds=@('Root\MttVDD');Inf=$null;Version=$null;Problem=22}
$global:EMVddFixture = @($gpu)
Expect-Failure 'device is absent'
$global:EMVddFixture = @($gpu,$vdd)
# Setup and task registration can succeed with a disabled, unbound devnode.
Expect-Failure 'not bound'
$vdd.Inf = 'oem33.inf'
Expect-Failure 'not bound'
$vdd.Version = '23.40.36.27'
& $script
$vdd.Problem = 0
& $script
$vdd.Problem = 52
Expect-Failure 'device problem 52'

# Setup checks only the device the repair step kept, named in a file.
$keptFile = Join-Path $env:TEMP ('em-vdd-kept-' + [guid]::NewGuid().ToString('N') + '.txt')
try {
    $vdd.Problem = 22
    $broken = [pscustomobject]@{InstanceId='ROOT\DISPLAY\0001';HardwareIds=@('Root\MttVDD');Inf=$null;Version=$null;Problem=0}
    $global:EMVddFixture = @($gpu,$broken,$vdd)
    [IO.File]::WriteAllText($keptFile, "ROOT\DISPLAY\0002`r`n")
    if ((& $script -KeptPath $keptFile) -notlike '*ROOT\DISPLAY\0002*') { throw 'The kept device beside a broken one was not verified' }
    Expect-Failure 'not bound'
    [IO.File]::WriteAllText($keptFile, 'ROOT\DISPLAY\0001')
    Expect-Failure 'not bound' $keptFile
    $vdd.Problem = 43; [IO.File]::WriteAllText($keptFile, 'ROOT\DISPLAY\0002')
    Expect-Failure 'device problem 43' $keptFile
    # Another device goes while the check runs: its properties are never read.
    $vanished = [pscustomobject]@{InstanceId='ROOT\DISPLAY\0003';HardwareIds=$null;Inf=$null;Version=$null;Problem=0;Vanished=$true}
    $vdd.Problem = 22; $global:EMVddFixture = @($gpu,$vanished,$vdd)
    if ((& $script -KeptPath $keptFile) -notlike '*ROOT\DISPLAY\0002*') { throw 'A device that went during the check failed it' }
    $global:EMVddFixture = @($gpu,$broken,$vdd); $vdd.Problem = 43
    # The repair step kept nothing, or named a device that is gone.
    [IO.File]::WriteAllText($keptFile, 'ROOT\DISPLAY\0009')
    Expect-Failure 'device is absent' $keptFile
    Remove-Item $keptFile
    Expect-Failure 'device is absent' $keptFile
} finally {
    if (Test-Path $keptFile) { Remove-Item $keptFile }
}
Write-Output 'PASS: absent, unbound disabled, missing version, bound disabled, active and rejected driver cases; kept device beside a broken one, kept device unbound or failing, another device gone during the check, none kept'
