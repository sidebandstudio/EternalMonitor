param(
    [ValidateSet('Home','Device','Performance','Settings')][string]$View = 'Home',
    [Parameter(Mandatory=$true)][string]$Path,
    [switch]$Connected,
    [switch]$TestAutostart
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class EMHostWindow {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int hgt, uint flags);
}
'@
$record = Get-Content (Join-Path (Split-Path -Parent $PSScriptRoot) 'host.pid.json') -Raw | ConvertFrom-Json
$p = Get-Process -Id $record.id
if ($p.Path -ne $record.path -or $p.StartTime.ToUniversalTime().Ticks.ToString() -ne $record.start) {
    throw 'The tracked host identity changed'
}
$deadline = (Get-Date).AddSeconds(15)
$pidCondition = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$p.Id)
do {
    $windows = [System.Windows.Automation.AutomationElement]::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children,$pidCondition)
    $window = @($windows | Where-Object { $_.Current.Name -eq 'EternalMonitor' }) | Select-Object -First 1
    if ($window) { break }
    if ((Get-Date) -gt $deadline) { throw 'The tracked host has no EternalMonitor GUI window' }
    Start-Sleep -Milliseconds 100
} while ($true)
$handle = [IntPtr]$window.Current.NativeWindowHandle
if ($window.Current.ProcessId -ne $p.Id -or $handle -eq [IntPtr]::Zero) { throw 'Unexpected GUI process' }
# The Rust process can own a console as well as its actual GUI window.
# Raise only the named GUI belonging to the verified tracked process.
if (![EMHostWindow]::SetWindowPos($handle,[IntPtr](-1),30,10,1100,1000,0x40)) { throw 'Could not raise the tracked host' }
[void][EMHostWindow]::SetForegroundWindow($handle)
# Names follow the automation contract in host/src/gui/mod.rs. In any
# language a control showing a translation keeps its English name as its
# AutomationId, so look that up first, then the name (text never translated).
function Find-HostElement([string]$Name, $ControlType) {
    foreach ($property in @([System.Windows.Automation.AutomationElement]::AutomationIdProperty,
                            [System.Windows.Automation.AutomationElement]::NameProperty)) {
        $condition = New-Object System.Windows.Automation.PropertyCondition($property,$Name)
        if ($ControlType) {
            $condition = New-Object System.Windows.Automation.AndCondition($condition,
                (New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty,$ControlType)))
        }
        $element = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$condition)
        if ($element) { return $element }
    }
    return $null
}
# Navigation is buttons; a label with the same text must not match.
function Invoke-HostControl([string]$Name) {
    $deadline = (Get-Date).AddSeconds(5)
    do {
        $control = Find-HostElement $Name ([System.Windows.Automation.ControlType]::Button)
        if ($control) { break }
        if ((Get-Date) -gt $deadline) { throw "Host control is absent: $Name" }
        Start-Sleep -Milliseconds 100
    } while ($true)
    $pattern = $null
    if ($control.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) { $pattern.Invoke() }
    elseif ($control.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern,[ref]$pattern)) { $pattern.Select() }
    else { throw "Host control cannot be invoked through UI Automation: $Name" }
}
# Advanced keeps open or shut while the app runs, so only open it when shut.
function Open-HostAdvanced {
    Start-Sleep -Milliseconds 300
    $advanced = Find-HostElement 'Advanced' ([System.Windows.Automation.ControlType]::Button)
    if (!$advanced) { throw 'Host control is absent: Advanced' }
    $toggle = $advanced.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    if ($toggle.Current.ToggleState -ne [System.Windows.Automation.ToggleState]::On) { $toggle.Toggle() }
}
# Upgrading an existing profile can leave What's New over every page.
# Only dismiss that specific card in this test's tracked window.
if ((Find-HostElement 'All changes' $null) -and
    (Find-HostElement 'Done' ([System.Windows.Automation.ControlType]::Button))) {
    Invoke-HostControl 'Done'
    Start-Sleep -Milliseconds 300
}
# From whichever page is open: Back leads home, and Settings, Advanced to Performance.
while (Find-HostElement 'Back' ([System.Windows.Automation.ControlType]::Button)) {
    Invoke-HostControl 'Back'
    Start-Sleep -Milliseconds 300
}
if ($View -eq 'Device') {
    Invoke-HostControl 'iPad settings'
} elseif ($View -ne 'Home') {
    Invoke-HostControl 'Settings'
    Open-HostAdvanced
}
if ($View -eq 'Performance') { Invoke-HostControl 'Performance' }
Start-Sleep -Milliseconds 300
$nodes = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
$names = @($nodes | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
$ids = @($nodes | ForEach-Object { $_.Current.AutomationId } | Where-Object { $_ })
# English names, whatever the window's language: ids, then names.
$english = @($ids + $names)
if ($View -eq 'Home') {
    if ($Connected) {
        foreach ($label in @('Second screen','Mirror','Graphics tablet','Disconnect')) {
            if (!($english -contains $label)) { throw "Connected home control absent: $label" }
        }
    } elseif ($english -contains 'Disconnect') { throw 'Host GUI shows a connected client' }
}
if ($View -eq 'Performance' -and $Connected) {
    foreach ($label in @('Connected iPad','Decode rate','Repaired fragments')) {
        if (!($english -contains $label)) { throw "Connected client evidence absent: $label" }
    }
}
if ($View -eq 'Device') {
    # R-gui streams without pairing. The iPad only shares its own
    # settings once paired. Picture is the host's quality selector.
    foreach ($label in @('Picture','Automatic','Sharper','Smoother')) {
        if (!($english -contains $label)) { throw "iPad settings control absent: $label" }
    }
}
if ($View -eq 'Settings') {
    foreach ($label in @('Second screen size','Forget all iPads','Address','Pairing code','USB connection','PC audio')) {
        if (!($english -contains $label)) { throw "Settings content absent: $label" }
    }
}
$autostart = $null
if ($TestAutostart) {
    if ($View -ne 'Settings') { throw 'Autostart must be tested from Settings' }
    # The switch's AutomationId is its row's English title; the row's label shares it.
    $checkbox = Find-HostElement 'Open when Windows starts' ([System.Windows.Automation.ControlType]::CheckBox)
    $toggle = $null
    if (!$checkbox -or !$checkbox.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$toggle)) {
        throw 'Startup checkbox has no UI Automation toggle'
    }
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run',$true)
    if (!$key) { throw 'Windows Run registry key is absent' }
    $originalPresent = $key.GetValueNames() -contains 'EternalMonitor'
    $originalValue = $key.GetValue('EternalMonitor',$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $originalKind = if ($originalPresent) { $key.GetValueKind('EternalMonitor') } else { $null }
    function Set-StartupFlag([bool]$Enabled) {
        $current = $toggle.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On
        if ($current -ne $Enabled) { $toggle.Toggle() }
        $deadline = (Get-Date).AddSeconds(5)
        while (($key.GetValueNames() -contains 'EternalMonitor') -ne $Enabled -or
               (($toggle.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On) -ne $Enabled)) {
            if ((Get-Date) -gt $deadline) { throw 'Startup checkbox did not update the registry' }
            Start-Sleep -Milliseconds 50
        }
    }
    try {
        Set-StartupFlag $false
        Set-StartupFlag $true
        if ($key.GetValue('EternalMonitor') -ne ('"' + $p.Path + '" --autostart')) {
            throw 'Startup command must be the quoted, current host executable and --autostart'
        }
        Set-StartupFlag $false
        $autostart = @{ enabled_path_verified=$true; disabled_value_absent=$true }
    } finally {
        try { Set-StartupFlag $originalPresent } finally {
            try {
                if ($originalPresent) { $key.SetValue('EternalMonitor',$originalValue,$originalKind) }
                else { $key.DeleteValue('EternalMonitor',$false) }
            } finally { $key.Dispose() }
        }
    }
    $autostart.restored = $true
}
$rect = $window.Current.BoundingRectangle
if ($rect.Width -lt 100 -or $rect.Height -lt 100) { throw 'Invalid host window bounds' }
New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
$bitmap = New-Object Drawing.Bitmap ([int]$rect.Width),([int]$rect.Height)
$graphics = [Drawing.Graphics]::FromImage($bitmap)
try {
    $graphics.CopyFromScreen([int]$rect.X,[int]$rect.Y,0,0,$bitmap.Size)
    $bitmap.Save($Path,[Drawing.Imaging.ImageFormat]::Png)
} finally { $graphics.Dispose(); $bitmap.Dispose() }
@{pid=$p.Id; view=$View; labels=$names; ids=$ids; screenshot=$Path; autostart=$autostart} | ConvertTo-Json -Depth 4
