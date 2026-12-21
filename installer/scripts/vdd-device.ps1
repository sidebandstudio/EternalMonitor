# The Virtual Display Driver's device, its driver packages and who installed them, shared by
# vdd-driver-repair.ps1 and vdd-driver-remove.ps1, which dot-source this file.
$hardwareId = 'Root\MttVDD'
# The driver package Setup ships, and the record that Setup installed the driver.
$driver = Join-Path (Split-Path $PSScriptRoot) 'driver'
$bundledInf = Join-Path $driver 'MttVDD.inf'
$marker = Join-Path $driver 'installed-by-eternalmonitor.txt'
# The record's text when Setup installed that package itself (host/src/vdd_settings.rs compares it).
$ownInstall = 'EternalMonitor'
# Where the driver reads its settings unless VDDPATH names another folder. The app writes them here.
$settingsFolder = 'C:\VirtualDisplayDriver'
$settingsKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'

$NativeSource = @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

namespace EternalMonitor {
    // Adds and removes a root-enumerated device, as devcon does. pnputil cannot add one, and removes
    // one only from Windows 10 build 19041.
    public static class RootDevice {
        [StructLayout(LayoutKind.Sequential)]
        struct DevInfo { public int Size; public Guid Class; public uint Instance; public IntPtr Reserved; }

        [DllImport("setupapi.dll", SetLastError = true)]
        static extern IntPtr SetupDiCreateDeviceInfoList(IntPtr classGuid, IntPtr window);
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiCreateDeviceInfoW(IntPtr set, string name, ref Guid classGuid, string description,
            IntPtr window, uint flags, ref DevInfo info);
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiOpenDeviceInfoW(IntPtr set, string id, IntPtr window, uint flags, ref DevInfo info);
        [DllImport("setupapi.dll", SetLastError = true)]
        static extern bool SetupDiSetDeviceRegistryPropertyW(IntPtr set, ref DevInfo info, uint property, byte[] value, int size);
        [DllImport("setupapi.dll", SetLastError = true)]
        static extern bool SetupDiCallClassInstaller(uint function, IntPtr set, ref DevInfo info);
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiGetDeviceInstanceIdW(IntPtr set, ref DevInfo info, StringBuilder id, int size, IntPtr needed);
        [DllImport("setupapi.dll")]
        static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);
        [DllImport("newdev.dll", SetLastError = true)]
        static extern bool DiUninstallDevice(IntPtr window, IntPtr set, ref DevInfo info, uint flags, out bool restart);

        const uint DICD_GENERATE_ID = 1, SPDRP_HARDWAREID = 1, DIF_REGISTERDEVICE = 0x19;
        static readonly Guid Display = new Guid("4D36E968-E325-11CE-BFC1-08002BE10318");

        static void Check(bool done) { if (!done) throw new Win32Exception(Marshal.GetLastWin32Error()); }

        static T With<T>(Func<IntPtr, DevInfo, T> work) {
            IntPtr set = SetupDiCreateDeviceInfoList(IntPtr.Zero, IntPtr.Zero);
            Check(set != new IntPtr(-1));
            try { return work(set, new DevInfo { Size = Marshal.SizeOf(typeof(DevInfo)) }); }
            finally { SetupDiDestroyDeviceInfoList(set); }
        }

        // A Display device with this hardware id and no driver yet. Returns its instance id.
        public static string Add(string hardwareId) {
            return With((set, info) => {
                Guid display = Display;
                Check(SetupDiCreateDeviceInfoW(set, "DISPLAY", ref display, null, IntPtr.Zero, DICD_GENERATE_ID, ref info));
                byte[] ids = Encoding.Unicode.GetBytes(hardwareId + "\0\0");
                Check(SetupDiSetDeviceRegistryPropertyW(set, ref info, SPDRP_HARDWAREID, ids, ids.Length));
                Check(SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, ref info));
                var id = new StringBuilder(256);
                Check(SetupDiGetDeviceInstanceIdW(set, ref info, id, id.Capacity, IntPtr.Zero));
                return id.ToString();
            });
        }

        // Removes the device, present or not, and its monitors.
        public static void Remove(string id) {
            With((set, info) => {
                bool restart;
                Check(SetupDiOpenDeviceInfoW(set, id, IntPtr.Zero, 0, ref info));
                Check(DiUninstallDevice(IntPtr.Zero, set, ref info, 0, out restart));
                return true;
            });
        }
    }
}
'@

function Use-Native {
    # A compiler warning must not cost the step.
    if (!('EternalMonitor.RootDevice' -as [type])) { Add-Type -TypeDefinition $NativeSource -IgnoreWarnings }
}

# The two Windows calls. The tests replace these.
function Add-RootDevice { Use-Native; [EternalMonitor.RootDevice]::Add($hardwareId) }
function Remove-RootDevice([string]$Id) { Use-Native; [EternalMonitor.RootDevice]::Remove($Id) }

# Every class, present or not. A query that fails stops the run: it is not an absent device.
function Get-VddDevices {
    @(Get-PnpDevice | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}

# One device by instance id, whatever its hardware ids now say. A query that fails stops the run.
function Get-Device([string]$Id) { @(Get-PnpDevice | Where-Object { $_.InstanceId -eq $Id })[0] }

function Get-Inf($device) { (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data }

function Test-Driverless($device) { $device.Class -ne 'Display' -or (Get-Inf $device) -notmatch '^oem[0-9]+\.inf$' }

# Windows can report a removal and leave the device in place, present or not, so it counts only
# once Windows no longer lists the device at all.
function Remove-Device([string]$Id) {
    Remove-RootDevice $Id
    if (Get-Device $Id) { throw "Windows did not remove the Virtual Display Driver device $Id." }
    Write-Output "Removed the Virtual Display Driver device $Id."
}

function Invoke-PnpUtil([string[]]$Arguments) {
    pnputil.exe @Arguments | Out-Null
    # 3010: done, takes effect after a restart. 259: staged, no device needed updating.
    if ($LASTEXITCODE -notin @(0, 3010, 259)) {
        throw "pnputil $($Arguments[0]) exited $LASTEXITCODE."
    }
}

# The names Windows gave these INFs' packages in its driver store. It publishes an exact copy of
# each INF as %windir%\INF\oemN.inf. An INF with the same bytes counts as this driver whatever
# catalog signed it: it is the same vendor driver.
function Find-Package([string[]]$Inf) {
    $hashes = @($Inf | Where-Object { $_ -and (Test-Path $_) } | ForEach-Object { (Get-FileHash $_).Hash })
    if (!$hashes) { return @() }
    @(Get-ChildItem (Join-Path $env:windir 'INF') -Filter 'oem*.inf' |
        Where-Object { $hashes -contains (Get-FileHash $_.FullName).Hash } | ForEach-Object { $_.Name })
}

# The vendor's own setup registers the driver, for whichever app ran it.
function Get-Registration {
    Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1' -ErrorAction SilentlyContinue |
        Where-Object { $_.InstallLocation -and $_.DisplayVersion } | Select-Object -First 1
}

# Whether EternalMonitor installed the driver. Up to 0.3.8 it ran the vendor's setup and recorded that
# exact registration. Since then it installs the package itself, which registers nothing: a
# registration beside that record is another app's.
function Test-Owned($Registration) {
    $expected = if ($Registration) {
        (Join-Path $Registration.InstallLocation 'unins000.exe') + "`r`n" + $Registration.DisplayVersion
    } else { $ownInstall }
    (Test-Path $marker) -and [IO.File]::ReadAllText($marker) -eq $expected
}

# The driver's own defaults, as its vendor's setup leaves them, until the app writes the iPad's
# sizes. A VDDPATH left by a removed install would send the driver elsewhere. Returns whether it
# added the file: one already there stays.
function Add-Settings {
    Remove-ItemProperty $settingsKey -Name VDDPATH -ErrorAction SilentlyContinue
    if (Test-Path "$settingsFolder\vdd_settings.xml") { return $false }
    New-Item -ItemType Directory -Force $settingsFolder | Out-Null
    Copy-Item (Join-Path $driver 'vdd_settings.xml') $settingsFolder
    $true
}

# The files Setup, the app and the driver write there, then the folders once nothing else is in them.
function Remove-Settings {
    Remove-Item "$settingsFolder\vdd_settings.xml", "$settingsFolder\vdd_settings.xml.tmp", "$settingsFolder\vdd_settings.xml.bak-*",
        "$settingsFolder\Logs\log_*.txt" -ErrorAction SilentlyContinue
    foreach ($folder in "$settingsFolder\Logs", $settingsFolder) {
        if ((Test-Path $folder) -and !(Get-ChildItem $folder -Force)) { Remove-Item $folder }
    }
}
