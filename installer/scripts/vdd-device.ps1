# The Virtual Display Driver's device, its driver packages, who installed them and what Setup did to
# them, shared by vdd-driver-repair.ps1 and vdd-driver-remove.ps1, which dot-source this file.
$hardwareId = 'Root\MttVDD'
# The driver package Setup ships, and the marker that says Setup installed the driver.
$driver = Join-Path (Split-Path $PSScriptRoot) 'driver'
$bundledInf = Join-Path $driver 'MttVDD.inf'
# The INF of the vendor's 25.05.03 setup, which EternalMonitor up to 0.3.8 ran.
$formerHash = 'BA6EC9A6900811305A8F7649F4541E6C7076FD0E0E0CF209942B830472C303DF'
$marker = Join-Path $driver 'installed-by-eternalmonitor.txt'
# The marker's text when Setup installed that package itself (host/src/vdd_settings.rs compares it).
$ownInstall = 'EternalMonitor'
# Where the driver reads its settings unless VDDPATH names another folder. The app writes them here.
$settingsFolder = 'C:\VirtualDisplayDriver'
$settingsKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
# What Setup did and is doing to the driver: see Read-Record.
$recordFile = Join-Path $driver 'setup-record.json'

$NativeSource = @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

namespace EternalMonitor {
    // Adds and removes a root-enumerated device, as devcon does, and puts a driver package on one
    // device. pnputil cannot add a device, removes one only from Windows 10 build 19041, and installs
    // a package on every matching device, if Windows ranks it above theirs.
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

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct InstallParams {
            public int Size; public uint Flags, FlagsEx; public IntPtr Window, Handler, Context, Queue, ClassReserved;
            public uint Reserved; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Path;
        }
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct DriverInfo {
            public int Size; public uint Type; public IntPtr Reserved;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Description;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Manufacturer;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Provider;
            public long Date, Version;
        }
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiGetDeviceInstallParamsW(IntPtr set, ref DevInfo info, ref InstallParams install);
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiSetDeviceInstallParamsW(IntPtr set, ref DevInfo info, ref InstallParams install);
        [DllImport("setupapi.dll", SetLastError = true)]
        static extern bool SetupDiBuildDriverInfoList(IntPtr set, ref DevInfo info, uint type);
        [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern bool SetupDiEnumDriverInfoW(IntPtr set, ref DevInfo info, uint type, uint index, ref DriverInfo driver);
        [DllImport("newdev.dll", SetLastError = true)]
        static extern bool DiInstallDevice(IntPtr window, IntPtr set, ref DevInfo info, ref DriverInfo driver, uint flags,
            out bool restart);

        const uint DICD_GENERATE_ID = 1, SPDRP_HARDWAREID = 1, DIF_REGISTERDEVICE = 0x19;
        const uint DI_ENUMSINGLEINF = 0x10000, DI_FLAGSEX_ALLOWEXCLUDEDDRVS = 0x800, SPDIT_COMPATDRIVER = 2;
        static readonly Guid Display = new Guid("4D36E968-E325-11CE-BFC1-08002BE10318");

        static void Check(bool done) { if (!done) throw new Win32Exception(Marshal.GetLastWin32Error()); }

        static T With<T>(Func<IntPtr, DevInfo, T> work) {
            IntPtr set = SetupDiCreateDeviceInfoList(IntPtr.Zero, IntPtr.Zero);
            Check(set != new IntPtr(-1));
            try { return work(set, new DevInfo { Size = Marshal.SizeOf(typeof(DevInfo)) }); }
            finally { SetupDiDestroyDeviceInfoList(set); }
        }

        // The instance id of the next device, to save before it exists. Nothing is left of the one this
        // makes to learn it.
        public static string NextId() {
            return With((set, info) => {
                Guid display = Display;
                Check(SetupDiCreateDeviceInfoW(set, "DISPLAY", ref display, null, IntPtr.Zero, DICD_GENERATE_ID, ref info));
                var id = new StringBuilder(256);
                Check(SetupDiGetDeviceInstanceIdW(set, ref info, id, id.Capacity, IntPtr.Zero));
                return id.ToString();
            });
        }

        // A Display device with this instance id and hardware id, and no driver yet.
        public static void Add(string id, string hardwareId) {
            With((set, info) => {
                Guid display = Display;
                Check(SetupDiCreateDeviceInfoW(set, id, ref display, null, IntPtr.Zero, 0, ref info));
                byte[] ids = Encoding.Unicode.GetBytes(hardwareId + "\0\0");
                Check(SetupDiSetDeviceRegistryPropertyW(set, ref info, SPDRP_HARDWAREID, ids, ids.Length));
                Check(SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, ref info));
                return true;
            });
        }

        // Puts the package of this published INF on this device alone, whatever Windows would choose,
        // and starts it, also when it was off. Returns whether Windows needs a restart to finish.
        public static bool Install(string id, string inf) {
            return With((set, info) => {
                Check(SetupDiOpenDeviceInfoW(set, id, IntPtr.Zero, 0, ref info));
                var install = new InstallParams { Size = Marshal.SizeOf(typeof(InstallParams)) };
                Check(SetupDiGetDeviceInstallParamsW(set, ref info, ref install));
                install.Flags |= DI_ENUMSINGLEINF; install.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS; install.Path = inf;
                Check(SetupDiSetDeviceInstallParamsW(set, ref info, ref install));
                Check(SetupDiBuildDriverInfoList(set, ref info, SPDIT_COMPATDRIVER));
                var driver = new DriverInfo { Size = Marshal.SizeOf(typeof(DriverInfo)) };
                Check(SetupDiEnumDriverInfoW(set, ref info, SPDIT_COMPATDRIVER, 0, ref driver));
                bool restart;
                Check(DiInstallDevice(IntPtr.Zero, set, ref info, ref driver, 0, out restart));
                return restart;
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

# The Windows calls. The tests replace these.
function Get-NextDeviceId { Use-Native; [EternalMonitor.RootDevice]::NextId() }
function Add-RootDevice([string]$Id) { Use-Native; [EternalMonitor.RootDevice]::Add($Id, $hardwareId) }
function Remove-RootDevice([string]$Id) { Use-Native; [EternalMonitor.RootDevice]::Remove($Id) }
function Install-RootDevice([string]$Id, [string]$Inf) { Use-Native; [EternalMonitor.RootDevice]::Install($Id, $Inf) }

# Every class, present or not. A query that fails stops the run: it is not an absent device.
function Get-VddDevices {
    @(Get-PnpDevice | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}

# One device by instance id, whatever its hardware ids now say. A query that fails stops the run.
function Get-Device([string]$Id) { @(Get-PnpDevice | Where-Object { $_.InstanceId -eq $Id })[0] }

function Get-Inf($device) { (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data }

function Test-Driverless($device) { $device.Class -ne 'Display' -or (Get-Inf $device) -notmatch '^oem[0-9]+\.inf$' }

# The new contents replace the old in one step: a stop leaves one or the other whole.
function Write-File([string]$Path, [string]$Text) {
    $new = "$Path.new"
    $stream = [IO.File]::Create($new)
    try { $bytes = [Text.Encoding]::UTF8.GetBytes($Text); $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) } finally { $stream.Dispose() }
    if (Test-Path $Path) { [IO.File]::Replace($new, $Path, [NullString]::Value) } else { [IO.File]::Move($new, $Path) }
}

# What Setup did to this PC, so that it undoes that and nothing else, and what it was doing when it
# stopped. It is saved before each change it names.
#   Step      'install' (nothing or not all of a new install is there, or an uninstall left something)
#             or 'update' (the device may be on a package that never passed its start check)
#   Boot      Windows' count of boots when the step began to wait for a restart
#   Devices   the devices Setup added
#   Packages  the driver packages Setup added to Windows, by their INF's SHA-256
#   Settings  Setup added the settings file
#   VddPath   the VDDPATH value a new install took away
#   Refused   the package, by its INF's SHA-256, that was refused, ran out of time or did not start
#   Marker    the marker's text while an uninstall runs: uninstall logs from before 0.3.9 delete the file
function Read-Record {
    $record = @{Step=''; Boot=0; Devices=@(); Packages=@(); Settings=$false; VddPath=''; Refused=''; Marker=''}
    if (Test-Path $recordFile) {
        $saved = try { [IO.File]::ReadAllText($recordFile) | ConvertFrom-Json } catch { Write-Host "Setup's record can't be read: $($_.Exception.Message)" }
        foreach ($name in @($record.Keys)) { if ($null -ne $saved.$name) { $record[$name] = $saved.$name } }
    }
    if ($record.Marker -and !(Test-Path $marker)) { Write-File $marker $record.Marker }
    $record
}

function Save-Record {
    if (@($record.Values | Where-Object { $_ })) { Write-File $recordFile ($record | ConvertTo-Json) }
    elseif (Test-Path $recordFile) { Remove-Item $recordFile }
}

function Get-InfHash([string[]]$Inf) { @($Inf | Where-Object { $_ -and (Test-Path $_) } | ForEach-Object { (Get-FileHash $_).Hash }) }

# The names Windows gave the packages of the INFs with these hashes in its driver store. It publishes
# an exact copy of each INF as %windir%\INF\oemN.inf. An INF with the same bytes counts as this driver
# whatever catalog signed it: it is the same vendor driver.
function Find-Package([string[]]$Hash) {
    $wanted = @($Hash | Where-Object { $_ })
    if (!$wanted) { return @() }
    @(Get-ChildItem (Join-Path $env:windir 'INF') -Filter 'oem*.inf' |
        Where-Object { $wanted -contains (Get-FileHash $_.FullName).Hash } | ForEach-Object { $_.Name })
}

# Windows can report a removal and leave the device in place, present or not, so it counts only
# once Windows no longer lists the device at all.
function Remove-Device([string]$Id) {
    if (Get-Device $Id) {
        Remove-RootDevice $Id
        if (Get-Device $Id) { throw "Windows did not remove the Virtual Display Driver device $Id." }
        Write-Output "Removed the Virtual Display Driver device $Id."
    }
    if ($record.Devices -contains $Id) { $record.Devices = @($record.Devices | Where-Object { $_ -ne $Id }); Save-Record }
}

# Adds the device Setup needs, recorded first, and returns its id.
function Add-Device {
    $id = Get-NextDeviceId
    $record.Devices = @($record.Devices) + $id; Save-Record
    Add-RootDevice $id
    $id
}

# Deletes the packages Setup added. Windows keeps one that any device uses. What it keeps stays recorded.
function Remove-Packages {
    foreach ($hash in @($record.Packages)) {
        foreach ($package in Find-Package $hash) { pnputil.exe /delete-driver $package | Out-Null }
        $left = Find-Package $hash
        if ($left) { Write-Output "Windows kept the driver package $($left -join ', '): pnputil exited $LASTEXITCODE." }
        else { $record.Packages = @($record.Packages | Where-Object { $_ -ne $hash }) }
    }
    Save-Record
}

# Whether a device by its instance id is one Setup added. Another app's can have the id by now: one
# on a package that isn't Setup's.
function Test-Added($device) {
    $record.Devices -contains $device.InstanceId -and ((Test-Driverless $device) -or
        (Find-Package (@($record.Packages) + (Get-InfHash $bundledInf))) -contains (Get-Inf $device))
}

# Removes the devices Setup added. One that Windows doesn't remove stays recorded.
function Remove-AddedDevices {
    foreach ($id in @($record.Devices)) {
        $device = Get-Device $id
        if ($device -and !(Test-Added $device)) { $record.Devices = @($record.Devices | Where-Object { $_ -ne $id }); continue }
        try { Remove-Device $id } catch { Write-Output $_.Exception.Message }
    }
}

# Takes a new install back: the devices, the packages and the settings Setup added. While a device
# is left, the marker and the step stay too, and the next Setup finishes. A package that is left
# stays recorded as Setup's.
function Undo-Install {
    Remove-AddedDevices
    Remove-Packages
    Restore-Settings
    if (!$record.Devices) {
        if (Test-Path $marker) { Remove-Item $marker }
        $record.Step = ''; $record.Boot = 0; $record.Marker = ''
    }
    Save-Record
}

# The vendor's own setup registers the driver, for whichever app ran it.
function Get-Registration {
    Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1' -ErrorAction SilentlyContinue |
        Where-Object { $_.InstallLocation -and $_.DisplayVersion } | Select-Object -First 1
}

# Whether EternalMonitor installed the driver. Up to 0.3.8 it ran the vendor's setup and recorded that
# exact registration. Since then it installs the package itself, which registers nothing: a
# registration beside that marker is another app's.
function Test-Owned($Registration) {
    $expected = if ($Registration) {
        (Join-Path $Registration.InstallLocation 'unins000.exe') + "`r`n" + $Registration.DisplayVersion
    } else { $ownInstall }
    (Test-Path $marker) -and [IO.File]::ReadAllText($marker) -eq $expected
}

# The driver's own defaults, as its vendor's setup leaves them, until the app writes the iPad's
# sizes, but on Direct3D 11 like the app's (SWAP_CHAIN in host/src/vdd_settings.rs). A VDDPATH left by
# a removed install would send the driver elsewhere. A settings file already there stays, unless it is
# damaged (Repair-Settings).
function Add-Settings {
    $path = (Get-ItemProperty $settingsKey -Name VDDPATH -ErrorAction SilentlyContinue).VDDPATH
    if ($path -and $path.TrimEnd('\') -ne $settingsFolder) {
        $record.VddPath = $path; Save-Record
        Remove-ItemProperty $settingsKey -Name VDDPATH
    }
    if (!(Test-Path "$settingsFolder\vdd_settings.xml")) { Write-DefaultSettings } else { Repair-Settings }
}

function Write-DefaultSettings {
    $record.Settings = $true; Save-Record
    New-Item -ItemType Directory -Force $settingsFolder | Out-Null
    Write-File "$settingsFolder\vdd_settings.xml" ([IO.File]::ReadAllText((Join-Path $driver 'vdd_settings.xml')).Replace('<D3D12SwapChain>true<', '<D3D12SwapChain>false<'))
}

# A PC that crashes while a file is written can leave it full of zeros. The driver then has no modes
# and shows no monitor, so such a settings file is replaced.
function Repair-Settings {
    $file = "$settingsFolder\vdd_settings.xml"
    if ((Test-Path $file) -and !@([IO.File]::ReadAllBytes($file) | Select-Object -First 64 | Where-Object { $_ })) { Write-DefaultSettings }
}

# Undoes Add-Settings: the files Setup, the app and the driver wrote there, then the folders once
# nothing else is in them, and VDDPATH.
function Restore-Settings {
    if ($record.Settings) {
        $file = "$settingsFolder\vdd_settings.xml"
        Remove-Item $file, "$file.new", "$file.tmp", "$file.bak-*", "$settingsFolder\Logs\log_*.txt" -ErrorAction SilentlyContinue
        foreach ($folder in "$settingsFolder\Logs", $settingsFolder) {
            if ((Test-Path $folder) -and !(Get-ChildItem $folder -Force)) { Remove-Item $folder }
        }
        $record.Settings = $false
    }
    if ($record.VddPath) {
        if (!(Test-Path $settingsKey)) { New-Item $settingsKey -Force | Out-Null }
        Set-ItemProperty $settingsKey -Name VDDPATH -Value $record.VddPath
        $record.VddPath = ''
    }
    Save-Record
}

# The settings file the app wrote before it knew this block gets it, as the app's next write gives it,
# so a start check runs the driver as the app will. A file the app didn't write stays as it is.
function Set-Direct3D11 {
    $file = "$settingsFolder\vdd_settings.xml"
    $head = "<?xml version=`"1.0`" encoding=`"utf-8`"?>`n<vdd_settings>`n"
    if (!(Test-Path $file)) { return }
    $text = [IO.File]::ReadAllText($file)
    if ($text.StartsWith($head, [StringComparison]::Ordinal) -and !$text.Contains('D3D12SwapChain')) {
        Write-File $file $text.Insert($head.Length, "    <iddcx>`n        <D3D12SwapChain>false</D3D12SwapChain>`n    </iddcx>`n")
    }
}
