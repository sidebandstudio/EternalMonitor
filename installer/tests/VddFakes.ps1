# A PC as the driver scripts see it, for Test-VddDriverRepair.ps1 and Test-VddDriverRemoval.ps1: PnP,
# the registry, pnputil and the calls that add, remove and install a device are replaced, and the
# scripts run from a scratch copy, so nothing is installed or removed. It can also misbehave as Windows
# can, and stop dead before any step, as at a crash (Get-StoppedPCs).
#
# Dot-source it with $root, the scratch folder, set. New-Scratch makes that folder.
#
# The driver store is the INFs published in %windir%\INF, here in the scratch folder: oem33 is the
# vendor's package from 25.05.03, oem50 the one Setup ships, oem77 another app's.
$store = "$root\windows\INF"
$vendorFolder = "$root\vendor"
$inf = "$vendorFolder\MttVDD.inf"
$bundledFile = "$root\driver\MttVDD.inf"
$markerFile = "$root\driver\installed-by-eternalmonitor.txt"
$recordPath = "$root\driver\setup-record.json"
$settings = "$root\settings\vdd_settings.xml"
# The app's note about a driver that fails, and its record of the last failed start.
$noteFile = "$root\settings\eternalmonitor-note.json"
$stateFile = "$root\driver\state.json"
$vendorMarker = "$vendorFolder\unins000.exe`r`n25.05.03"
$d1 = 'ROOT\DISPLAY\0001'; $d2 = 'ROOT\DISPLAY\0002'; $d3 = 'ROOT\DISPLAY\0003'; $d4 = 'ROOT\DISPLAY\0004'

function New-Scratch([string]$ScriptsPath) {
    New-Item -ItemType Directory -Force "$root\scripts", "$root\driver", $vendorFolder, $store | Out-Null
    Copy-Item "$ScriptsPath\vdd-driver-repair.ps1", "$ScriptsPath\vdd-driver-remove.ps1" "$root\scripts"
    # The shared functions, with the calls that change the PC replaced and the driver's folder moved.
    [IO.File]::WriteAllText("$root\scripts\vdd-device.ps1", [IO.File]::ReadAllText("$ScriptsPath\vdd-device.ps1") + @'

$settingsFolder = (Split-Path $PSScriptRoot) + '\settings'
$noteFile = Join-Path $settingsFolder $noteName
$settingsKey = (Split-Path $PSScriptRoot) + '\windows'
$shortcuts = (Split-Path $PSScriptRoot) + '\shortcuts'
function Get-StateFiles { $driver + '\state.json' }
function Read-Screens { [pscustomobject]@{Screens=$global:EMPC.Screens} }
function Test-Trusted { $global:EMPC.Trusted }
function Add-RootDevice { Invoke-AddFake }
function Remove-Registration { Step 'unregister'; $global:EMPC.Registration = $null }
$formerHash = $global:EMPC.FormerHash
function Remove-RootDevice([string]$Id) { Invoke-RemoveFake $Id }
function Install-RootDevice([string]$Id, [string]$Inf) { Invoke-InstallFake $Id $Inf }
if (Test-Path function:Save-Record) {
    $saveRecord = ${function:Save-Record}; $writeFile = ${function:Write-File}
    function Save-Record { Step; & $saveRecord }
    function Write-File([string]$Path, [string]$Text) { if ($Path -ne $recordFile) { Step }; & $writeFile $Path $Text }
}
'@)
    [IO.File]::WriteAllText($bundledFile, 'MttVDD 26.12.3')
    [IO.File]::WriteAllText("$root\driver\vdd_settings.xml", "<iddcx>`r`n<D3D12SwapChain>true</D3D12SwapChain>")
}

# The files of the vendor's setup, and its shortcuts.
$vendorFiles = 'MttVDD.dll', 'mttvdd.cat', 'nefconw.exe', 'install.bat', 'uninstall.bat', 'fixxml.ps1', 'unins000.exe', 'unins000.dat', 'ControlApp\VDDControl.exe'
$shortcutFiles = 'VDD Control.lnk', 'Visit Homepage.url', 'Uninstall.lnk'

# A PC with the driver EternalMonitor up to 0.3.8 installed: the vendor's setup registered it, and
# Setup recorded that. Without devices yet.
function Reset-PC {
    New-Item -ItemType Directory -Force "$vendorFolder\ControlApp", "$root\shortcuts" | Out-Null
    [IO.File]::WriteAllText($inf, 'MttVDD 25.05.03')
    foreach ($file in $vendorFiles) { [IO.File]::WriteAllText("$vendorFolder\$file", 'test fixture; never executed') }
    foreach ($file in $shortcutFiles) { [IO.File]::WriteAllText("$root\shortcuts\$file", 'test fixture') }
    [IO.File]::WriteAllText("$store\oem33.inf", 'MttVDD 25.05.03')
    [IO.File]::WriteAllText("$store\oem77.inf", 'another package')
    [IO.File]::WriteAllText($markerFile, $vendorMarker)
    Remove-Item "$store\oem50.inf", $recordPath, "$recordPath.new", $stateFile -ErrorAction SilentlyContinue
    if (Test-Path "$root\settings") { Remove-Item "$root\settings" -Recurse }
    $global:EMPC = @{
        FormerHash = (Get-FileHash $inf).Hash
        Registration = [pscustomobject]@{InstallLocation=$vendorFolder; DisplayVersion='25.05.03'}
        Calls = @(); Next = 1; Steps = 0; StopAt = 0; Boot = 7; VddPath = $null
        # pnputil: what adding the shipped package returns (0, 3010 and 259 still add it, the last two
        # without a device), what deleting one returns, and whether it says 0 and keeps it.
        Stage = 0; Delete = 0; DeleteLies = $false
        # Whether Windows takes the package without a question, and the screens that are on.
        Trusted = $false; Screens = @([pscustomobject]@{Internal=$true})
        # Putting the shipped package on a device: 'ok', 'restart' (nothing until then), 'nothing' or
        # 'throws'. The vendor's: the same.
        Install = 'ok'; InstallOld = 'ok'
        # Whether a device starts on the shipped package, on the vendor's, and shows a monitor on the
        # shipped one, and on any.
        NewStarts = $true; OldStarts = $true; NewMonitor = $true; Monitors = $true
        # Turning a device on or off throws, turning it off throws this many times, or is ignored.
        EnableThrows = $false; DisableThrows = $false; DisableRefuses = 0; DisableIgnored = $false
        # Devices Windows reports removing that stay, that stay registered but not present, or without
        # their hardware ids, and a device query that fails once, right after a removal.
        Sticky = @(); Phantom = @(); Stripped = @(); FailQueryAfterRemove = $false; QueryFails = $false
        # Device changes made during a removal, and while the script checks a device's package or reads
        # whether any device runs just before a removal; each gets the device's id.
        OnRemove = @{}; OnPackageCheck = $null; OnRunningCheck = $null
        Devices = @([pscustomobject]@{InstanceId='PCI\GPU';HardwareID=@('PCI\GPU');Class='Display';Inf='oem1.inf';Problem=0;Present=$true;Status='OK'})
    }
}
# The app's note: the driver failed this often in a row.
function Set-Note([int]$Failures, [bool]$PanelLost = $false) {
    New-Item -ItemType Directory -Force "$root\settings" | Out-Null
    [IO.File]::WriteAllText($noteFile, (@{format=1; driver='25.05.03'; failures=$Failures; panel_lost=$PanelLost} | ConvertTo-Json))
}
# Runs the driver step as Setup does: a step that needs the package first says so before it changes
# anything, and runs again once Windows has it (RunVddDriverStep in EternalMonitor.iss).
function Invoke-DriverStep([hashtable]$Arguments = @{}) {
    $record = "$(if (Test-Path $recordPath) { [IO.File]::ReadAllText($recordPath) })"
    & "$root\scripts\vdd-driver-repair.ps1" @Arguments
    if ($LASTEXITCODE -ne 15) { return }
    if ($global:EMPC.Calls -or "$(if (Test-Path $recordPath) { [IO.File]::ReadAllText($recordPath) })" -ne $record) { throw 'The step changed something before it had the package' }
    & "$root\scripts\vdd-driver-repair.ps1" -Package
    if ($LASTEXITCODE -ne 0) { return }
    & "$root\scripts\vdd-driver-repair.ps1" @Arguments
    if ($LASTEXITCODE -eq 15) { throw 'The step asked for the package again' }
}
# A PC that never had the driver.
function Reset-NewPC { Reset-PC; $global:EMPC.Registration = $null; Remove-Item $markerFile, "$store\oem33.inf" }

# A device without a driver has no class once its package is gone from the driver store (Windows
# reports it as Unknown), and one just added is a Display device with none.
function Add-Vdd([string]$Inf, [int]$Problem, [string]$Class = $(if ($Inf) { 'Display' } else { '' })) {
    $id = 'ROOT\DISPLAY\{0:D4}' -f ($global:EMPC.Next++)
    $global:EMPC.Devices += [pscustomobject]@{InstanceId=$id;HardwareID=@('Root\MttVDD');Class=$Class;Inf=$(if ($Inf) { $Inf } else { $null });Problem=$Problem;Present=$true;Status='OK'}
    $id
}
function Get-Vdd { @($global:EMPC.Devices | Where-Object { $_.HardwareID -contains 'Root\MttVDD' }) }
function Set-Vdd([string]$Id, [string]$Property, $Value) { ($global:EMPC.Devices | Where-Object InstanceId -eq $Id).$Property = $Value }
function Show-Vdd { (Get-Vdd | ForEach-Object { "$($_.InstanceId):$($_.Class):$($_.Inf):$($_.Problem)$(if (!$_.Present) { ':gone' })" }) -join ' ' }
function Working { @(Get-Vdd | Where-Object { $_.Present -and $_.Class -eq 'Display' -and $_.Inf -and $_.Problem -in @(0, 22) }) }
function Stored { (@('oem33', 'oem50', 'oem77') | Where-Object { Test-Path "$store\$_.inf" }) -join ' ' }
function Saved { if (Test-Path $recordPath) { [IO.File]::ReadAllText($recordPath) | ConvertFrom-Json } else { [pscustomobject]@{Step='';Refused='';Device='';Devices=@();Packages=@();Boot=0} } }

# Everything that changes the PC passes here first. At StopAt the process ends, with no cleanup.
function Step([string]$Call) {
    $global:EMPC.Steps++
    if ($global:EMPC.Steps -eq $global:EMPC.StopAt) { $global:EMPC | Export-Clixml "$root\pc.xml"; [Environment]::Exit(99) }
    if ($Call) { $global:EMPC.Calls += $Call }
}
# The registration, the marker and Setup's record name the vendor's folder, which moves with the PC.
function Move-Paths([string]$From, [string]$To) {
    if ($global:EMPC.Registration) { $global:EMPC.Registration.InstallLocation = "$To\vendor" }
    foreach ($file in "$To\driver\installed-by-eternalmonitor.txt", "$To\driver\setup-record.json") {
        if (Test-Path $file) { [IO.File]::WriteAllText($file, [IO.File]::ReadAllText($file).Replace("$From\", "$To\").Replace("$From\".Replace('\', '\\'), "$To\".Replace('\', '\\'))) }
    }
}
# Runs a script on copies of this PC, each stopped before another step, in processes of their own that
# end for real. Returns the folder of each stopped copy, in order, for Restore-PC.
function Get-StoppedPCs([string]$Script, [hashtable]$Arguments, [int]$Most = 24) {
    $powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $batch = @(Get-ChildItem "$root-*").Count
    $runs = New-Object Collections.Generic.List[object]
    foreach ($step in 1..$Most) {
        $copy = "$root-$batch-$step"
        Copy-Item $root $copy -Recurse
        Move-Paths $root $copy
        $global:EMPC.Steps = 0; $global:EMPC.StopAt = $step
        $global:EMPC | Export-Clixml "$copy\pc.xml"
        Move-Paths $copy $root
        $Arguments | Export-Clixml "$copy\arguments.xml"
        [IO.File]::WriteAllText("$copy\run.ps1", @"
`$root = '$copy'; . '$PSCommandPath'
`$env:windir = "`$root\windows"
`$global:EMPC = Import-Clixml "`$root\pc.xml"
`$arguments = Import-Clixml "`$root\arguments.xml"
& "`$root\scripts\$Script" @arguments 2>`$null | Out-Null
"@)
        $start = New-Object Diagnostics.ProcessStartInfo($powershell, "-NoProfile -ExecutionPolicy Bypass -File `"$copy\run.ps1`"")
        $start.UseShellExecute = $false; $start.CreateNoWindow = $true; $start.EnvironmentVariables['windir'] = $env:SystemRoot
        $runs.Add([pscustomobject]@{Folder=$copy; Process=[Diagnostics.Process]::Start($start)})
        # Eight at a time.
        if ($step % 8 -eq 0) { $runs | ForEach-Object { $_.Process.WaitForExit() } }
    }
    $global:EMPC.StopAt = 0
    $runs | ForEach-Object { $_.Process.WaitForExit() }
    if (!@($runs | Where-Object { $_.Process.ExitCode -ne 99 })) { throw "$Script takes more than $Most steps: update this test" }
    foreach ($run in $runs) { if ($run.Process.ExitCode -eq 99) { $run.Folder } else { Remove-Item $run.Folder -Recurse -Force } }
}
# This PC becomes that copy.
function Restore-PC([string]$From) {
    foreach ($folder in 'driver', 'windows', 'settings', 'vendor', 'shortcuts') {
        if (Test-Path "$root\$folder") { Remove-Item "$root\$folder" -Recurse }
        if (Test-Path "$From\$folder") { Copy-Item "$From\$folder" $root -Recurse }
    }
    $global:EMPC = Import-Clixml "$From\pc.xml"
    $global:EMPC.StopAt = 0
    Move-Paths $From $root
}

function Get-StartProblem($device) {
    $starts = if ($device.Inf -eq 'oem50.inf') { $global:EMPC.NewStarts } else { $global:EMPC.OldStarts }
    if ($starts) { 0 } else { 43 }
}
function Get-MonitorId($device) {
    if ($device.Problem -eq 0 -and $device.Inf -and $global:EMPC.Monitors -and ($device.Inf -ne 'oem50.inf' -or $global:EMPC.NewMonitor)) { "DISPLAY\MTT1337\$($device.InstanceId.Substring(13))" }
}
# Every device, present or not, in every class.
function Get-PnpDevice {
    [CmdletBinding()] param([string]$Class,[switch]$PresentOnly,[string]$InstanceId)
    if ($Class -or $PresentOnly -or $InstanceId) { throw 'Must query every device' }
    if ($global:EMPC.QueryFails) { $global:EMPC.QueryFails = $false; throw 'Generic failure' }
    $global:EMPC.Devices
    foreach ($device in Get-Vdd) { $id = Get-MonitorId $device; if ($id) { [pscustomobject]@{InstanceId=$id;HardwareID=@('MONITOR\MTT1337');Class='Monitor';Problem=0;Present=$true;Status='OK'} } }
}
function Get-PnpDeviceProperty {
    [CmdletBinding()] param([string]$InstanceId,[string]$KeyName)
    $callers = @((Get-PSCallStack).FunctionName)
    if ($global:EMPC.OnPackageCheck -and $callers -contains 'Test-OwnPackage') { & $global:EMPC.OnPackageCheck $InstanceId }
    if ($global:EMPC.OnRunningCheck -and $callers -contains 'Get-Working' -and $callers -notcontains 'Get-Survivor') { & $global:EMPC.OnRunningCheck $InstanceId }
    $device = $global:EMPC.Devices | Where-Object { $_.InstanceId -eq $InstanceId }
    if (!$device) { throw "No device $InstanceId" }
    [pscustomobject]@{Data=$(switch ($KeyName) {
        'DEVPKEY_Device_DriverInfPath' { $device.Inf }
        'DEVPKEY_Device_Children' { Get-MonitorId $device }
        default { throw "Unexpected property $KeyName" }
    })}
}
function Get-ItemProperty {
    [CmdletBinding()] param([string[]]$Path, [string]$Name)
    if ($Name -eq 'BootId') { [pscustomobject]@{BootId=$global:EMPC.Boot} }
    elseif ($Name -eq 'VDDPATH') { if ($global:EMPC.VddPath) { [pscustomobject]@{VDDPATH=$global:EMPC.VddPath} } }
    else { $global:EMPC.Registration }
}
function Remove-ItemProperty { [CmdletBinding()] param([string]$Path, [string]$Name) Step; $global:EMPC.VddPath = $null }
function Set-ItemProperty { [CmdletBinding()] param([string]$Path, [string]$Name, $Value) Step; $global:EMPC.VddPath = $Value }
# A test can hold a file open until the scripts first wait.
function Start-Sleep { param([int]$Seconds, [int]$Milliseconds) if ($global:Held) { $global:Held.Dispose(); $global:Held = $null } }

# Puts a device on a package and starts it.
function Set-Bound($device, [string]$Name) { $device.Inf = $Name; $device.Class = 'Display'; $device.Problem = Get-StartProblem $device }
function global:pnputil.exe {
    $verb = $args[0]; $package = $args[1]
    # An INF to add is known by its text, as Windows knows it by its content: the scripts can write the
    # path differently from the test, long where TEMP is a short 8.3 one, as on CI.
    $text = if ($verb -eq '/add-driver') { [IO.File]::ReadAllText($package) }
    $new = $package -eq 'oem50.inf' -or $text -eq 'MttVDD 26.12.3'
    Step "$(if ($verb -eq '/add-driver') { 'stage' } else { 'delete' }) $(if ($new) { 'new' } else { 'old' })"
    switch ($verb) {
        '/add-driver' {
            if ($text -notin 'MttVDD 25.05.03', 'MttVDD 26.12.3') { throw "Bad add-driver: $args" }
            $global:LASTEXITCODE = if ($new) { $global:EMPC.Stage } else { 0 }
            if ($global:LASTEXITCODE -notin 0, 3010, 259) { return }
            Copy-Item $package "$store\$(if ($new) { 'oem50.inf' } else { 'oem33.inf' })"
            # With /install Windows puts it on every device it ranks it best for, on or off as they were.
            if ($args[2] -eq '/install' -and $global:LASTEXITCODE -eq 0) {
                foreach ($device in Get-Vdd | Where-Object { !$_.Inf -or $new }) {
                    if ($device.Inf) { $device.Inf = 'oem50.inf' } else { Set-Bound $device $(if ($new) { 'oem50.inf' } else { 'oem33.inf' }) }
                }
            }
        }
        '/delete-driver' {
            $used = @($global:EMPC.Devices | Where-Object Inf -eq $package)
            $global:LASTEXITCODE = if ($global:EMPC.Delete) { $global:EMPC.Delete } elseif ($used -and $args[2] -ne '/uninstall') { 0xE000023D } else { 0 }
            if ($global:LASTEXITCODE -or $global:EMPC.DeleteLies) { return }
            Remove-Item "$store\$package"
            foreach ($device in $used) { if (Test-Path "$store\oem33.inf") { $device.Inf = 'oem33.inf' } else { $device.Inf = $null; $device.Class = '' } }
        }
        default { throw "Unexpected pnputil $verb" }
    }
}
function Invoke-AddFake {
    Step 'add'
    Add-Vdd $null 28 'Display'
}
function Invoke-InstallFake([string]$Id, [string]$Inf) {
    $name = Split-Path $Inf -Leaf
    if ($name -notin 'oem33.inf', 'oem50.inf' -or !(Test-Path $Inf)) { throw "Bad package $Inf" }
    $new = $name -eq 'oem50.inf'
    Step "install $(if ($new) { 'new' } else { 'old' })"
    switch ($(if ($new) { $global:EMPC.Install } else { $global:EMPC.InstallOld })) {
        'restart' { return $true }
        'nothing' { return $false }
        'throws' { throw 'Generic failure' }
    }
    Set-Bound (Get-Vdd | Where-Object InstanceId -eq $Id) $name
    $false
}
function Invoke-RemoveFake([string]$Id) {
    Step "remove $Id"
    if ($global:EMPC.OnRemove[$Id]) { & $global:EMPC.OnRemove[$Id] }
    if ($global:EMPC.Sticky -contains $Id) { }
    elseif ($global:EMPC.Stripped -contains $Id) { Set-Vdd $Id HardwareID @() }
    elseif ($global:EMPC.Phantom -contains $Id) { Set-Vdd $Id Present $false }
    else { $global:EMPC.Devices = @($global:EMPC.Devices | Where-Object { $_.InstanceId -ne $Id }) }
    if ($global:EMPC.FailQueryAfterRemove) { $global:EMPC.QueryFails = $true }
}
function Enable-PnpDevice {
    [CmdletBinding(SupportsShouldProcess)] param([string]$InstanceId)
    Step 'on'
    if ($global:EMPC.EnableThrows) { throw 'Generic failure' }
    $device = Get-Vdd | Where-Object InstanceId -eq $InstanceId
    $device.Problem = Get-StartProblem $device
}
function Disable-PnpDevice {
    [CmdletBinding(SupportsShouldProcess)] param([string]$InstanceId)
    Step 'off'
    if ($global:EMPC.DisableThrows -or $global:EMPC.DisableRefuses-- -gt 0) { throw 'Generic failure' }
    if (!$global:EMPC.DisableIgnored) { Set-Vdd $InstanceId Problem 22 }
}
# The scripts start no program.
function Start-Process { throw "Setup started a program: $args" }

function Remove-Scratch([string]$Windir) {
    $env:windir = $Windir
    Remove-Item "$root*" -Recurse -Force
    Remove-Item function:global:pnputil.exe -ErrorAction SilentlyContinue
    Remove-Variable EMPC -Scope Global -ErrorAction SilentlyContinue
    $global:LASTEXITCODE = 0
}
