# The Virtual Display Driver's device, its driver packages, who installed them and what Setup did to
# them, shared by vdd-driver-repair.ps1 and vdd-driver-remove.ps1, which dot-source this file.
$hardwareId = 'Root\MttVDD'
# The driver package Setup ships, and the marker that says Setup installed the driver.
$driver = Join-Path (Split-Path $PSScriptRoot) 'driver'
$bundledInf = Join-Path $driver 'MttVDD.inf'
# The INF of the vendor's 25.05.03 setup, which EternalMonitor up to 0.3.8 ran. 0.3.8 over a newer
# install runs it again, so an own install's device can be on that package too.
$formerHash = 'BA6EC9A6900811305A8F7649F4541E6C7076FD0E0E0CF209942B830472C303DF'
$marker = Join-Path $driver 'installed-by-eternalmonitor.txt'
# The marker's text when Setup installed that package itself (host/src/vdd_settings.rs compares it).
$ownInstall = 'EternalMonitor'
# Where the driver reads its settings unless VDDPATH names another folder. The app writes them here.
$settingsFolder = 'C:\VirtualDisplayDriver'
$settingsKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
# What the vendor's setup added besides its folder: its entry in Windows' list of apps and its shortcuts.
$registrationKeys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1',
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VirtualDisplayDriver_is1'
$shortcuts = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'VDDbyMTT'
# What Setup did and is doing to the driver: see Read-Record.
$recordFile = Join-Path $driver 'setup-record.json'
# The app's note about a driver that fails on this PC (Get-KeepReason in vdd-driver-repair.ps1).
$noteName = 'eternalmonitor-note.json'
$noteFile = Join-Path $settingsFolder $noteName

$NativeSource = @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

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

        // Adds a Display device with this hardware id and no driver yet, and returns its instance id.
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

        // Puts the package of this published INF on this device, whatever Windows would choose, and
        // starts it, also when it was off. Returns whether Windows needs a restart to finish. On a
        // test PC, Windows also moved another device off the driver's older package with it.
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

    // Where an open file really is, and a path with its short 8.3 names written out. Links in it stay.
    public static class Paths {
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, uint size, uint flags);
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        static extern uint GetLongPathNameW(string name, StringBuilder path, uint size);
        const int Size = 1024;

        static string Read(StringBuilder path, uint length) {
            if (length == 0 || length >= Size) throw new Win32Exception(Marshal.GetLastWin32Error());
            return path.ToString();
        }
        public static string Real(SafeFileHandle file) {
            var path = new StringBuilder(Size);
            string real = Read(path, GetFinalPathNameByHandleW(file, path, Size, 0));
            return real.StartsWith(@"\\?\") ? real.Substring(4) : real;
        }
        public static string Long(string name) {
            var path = new StringBuilder(Size);
            return Read(path, GetLongPathNameW(name, path, Size));
        }
    }
}
'@

function Use-Native {
    # A compiler warning must not cost the step.
    if (!('EternalMonitor.RootDevice' -as [type])) { Add-Type -TypeDefinition $NativeSource -IgnoreWarnings }
}

# Opens a new file in this folder, which goes when it is closed, and returns it. Windows renames no
# folder while a file in it is open. Returns nothing when there is no folder or a link leads to it.
function Enter-Folder([string]$Folder) {
    if (!(Test-Path -LiteralPath $Folder -PathType Container)) { return }
    Use-Native
    $name = Join-Path $Folder ([IO.Path]::GetRandomFileName())
    $file = New-Object IO.FileStream($name, [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
    if ([EternalMonitor.Paths]::Real($file.SafeFileHandle) -eq [EternalMonitor.Paths]::Long($file.Name)) { return $file }
    $file.Dispose()
}

# The Windows calls. The tests replace these.
function Add-RootDevice { Use-Native; [EternalMonitor.RootDevice]::Add($hardwareId) }
function Remove-RootDevice([string]$Id) { Use-Native; [EternalMonitor.RootDevice]::Remove($Id) }
function Install-RootDevice([string]$Id, [string]$Inf) { Use-Native; [EternalMonitor.RootDevice]::Install($Id, $Inf) }

# The screens that are on. In a scope of its own: the guard's script has names in common with this one.
function Read-Screens { & { . (Join-Path $PSScriptRoot 'display-guard.ps1'); Read-Screens } }
# The app's record of its last failed start, for everyone who has a profile on this PC.
function Get-StateFiles {
    Get-ChildItem 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList' |
        ForEach-Object { Join-Path $_.GetValue('ProfileImagePath') 'AppData\Roaming\EternalMonitor\second-screen-state.json' }
}
# Whether Windows adds the package without a question: its publisher is trusted already.
function Test-Trusted {
    try {
        $signer = (Get-AuthenticodeSignature (Join-Path $driver 'mttvdd.cat')).SignerCertificate.Thumbprint
        $signer -and @(Get-ChildItem Cert:\LocalMachine\TrustedPublisher | Where-Object { $_.Thumbprint -eq $signer })
    } catch { $false }
}

# Every class, present or not. A query that fails stops the run: it is not an absent device.
function Get-VddDevices {
    @(Get-PnpDevice | Where-Object { $_.HardwareID -contains $hardwareId } | Sort-Object InstanceId)
}

# One device by instance id, whatever its hardware ids now say. A query that fails stops the run.
function Get-Device([string]$Id) { @(Get-PnpDevice | Where-Object { $_.InstanceId -eq $Id })[0] }

function Get-Inf($device) { (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName 'DEVPKEY_Device_DriverInfPath').Data }

function Test-Driverless($device) { $device.Class -ne 'Display' -or (Get-Inf $device) -notmatch '^oem[0-9]+\.inf$' }

# The new contents replace the old in one step: a stop leaves one or the other whole. Another program,
# such as a virus scanner, can hold the file for a moment.
function Write-File([string]$Path, [string]$Text) {
    $new = "$Path.new"
    $stream = [IO.File]::Create($new)
    try { $bytes = [Text.Encoding]::UTF8.GetBytes($Text); $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) } finally { $stream.Dispose() }
    for ($try = 1; ; $try++) {
        try { if (Test-Path $Path) { [IO.File]::Replace($new, $Path, [NullString]::Value) } else { [IO.File]::Move($new, $Path) }; return } catch { if ($try -eq 10) { throw } }
        Start-Sleep -Milliseconds 500
    }
}

# What Setup did to this PC, so that it undoes that and nothing else, and what it was doing when it
# stopped. It is saved before each change it names.
#   Step      'install' (nothing or not all of a new install is there, or an uninstall left something)
#             or 'update' (Device may be on a package that never passed its start check)
#   Device    the device the update changes
#   Boot      Windows' count of boots when the step began to wait for a restart
#   Devices   the devices Setup added
#   Packages  the driver packages Setup added to Windows, by their INF's SHA-256
#   Settings  Setup added the settings file
#   VddPath   the VDDPATH value a new install took away
#   Refused   the package, by its INF's SHA-256, that was refused, ran out of time or did not start
#   Marker    the marker's text while an uninstall runs: uninstall logs from before 0.3.9 delete the file
function Read-Record {
    $record = @{Step=''; Boot=0; Device=''; Devices=@(); Packages=@(); Settings=$false; VddPath=''; Refused=''; Marker=''}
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

# Adds the device Setup needs, records it at once, and returns its id. A stop in between leaves a
# device without a driver, which the next run removes.
function Add-Device {
    $id = Add-RootDevice
    $record.Devices = @(@($record.Devices) + $id | Select-Object -Unique); Save-Record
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
        $record.Step = ''; $record.Boot = 0; $record.Device = ''; $record.Marker = ''
    }
    Save-Record
}

# The vendor's own setup registers the driver, for whichever app ran it.
function Get-Registration {
    Get-ItemProperty $registrationKeys -ErrorAction SilentlyContinue | Where-Object { $_.InstallLocation -and $_.DisplayVersion } | Select-Object -First 1
}

# Removes the vendor's registry keys, its entry in Windows' list of apps last. The tests replace this.
function Remove-Registration {
    foreach ($key in @($settingsKey) + $registrationKeys) { if (Test-Path $key) { Remove-Item $key } }
    $vendorKey = Split-Path $settingsKey
    if ((Test-Path $vendorKey) -and !(Get-ChildItem $vendorKey) -and !(Get-Item $vendorKey).Property) { Remove-Item $vendorKey }
}

# What the vendor's setup put on the PC for an install up to 0.3.8, which Uninstall removes itself:
# its files by name, its shortcuts and its registry keys. Files someone else added there stay.
function Remove-Vendor($Registration) {
    $folder = $Registration.InstallLocation.TrimEnd('\')
    Remove-Files "$folder\ControlApp" 'VDDControl.exe'
    Remove-Files $folder 'MttVDD.dll', 'MttVDD.inf', 'MttVDD.cat', 'nefconw.exe', 'install.bat', 'uninstall.bat', 'fixxml.ps1', 'unins000.*'
    Remove-Files $shortcuts 'VDD Control.*', 'Visit Homepage.url', 'Uninstall.*'
    Remove-Registration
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
    $file = "$settingsFolder\vdd_settings.xml"
    if (!(Test-Path $settingsFolder)) { New-Item -ItemType Directory $settingsFolder | Out-Null }
    $hold = Enter-Folder $settingsFolder
    try {
        if (!$hold -or (Test-Link $file)) { throw "$file is a link: Setup does not write it." }
        if (Test-Path $file) { Remove-Item $file }
        # A new file, which fails if anything has that name by now.
        $bytes = [Text.Encoding]::UTF8.GetBytes([IO.File]::ReadAllText((Join-Path $driver 'vdd_settings.xml')).Replace('<D3D12SwapChain>true<', '<D3D12SwapChain>false<'))
        $stream = [IO.File]::Open($file, 'CreateNew', 'Write', 'None')
        try { $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) } finally { $stream.Dispose() }
    } finally { if ($hold) { $hold.Dispose() } }
}

# A PC that crashes while a file is written can leave it empty or full of zeros. The driver then has no
# modes and shows no monitor, so such a settings file is replaced.
function Repair-Settings {
    $file = "$settingsFolder\vdd_settings.xml"
    if ((Test-Path $file) -and !(Test-Link $file) -and !@([IO.File]::ReadAllBytes($file) | Select-Object -First 64 | Where-Object { $_ })) { Write-DefaultSettings }
}

# What a JSON file says. Nothing when there is none, or a link in its place.
function Read-Json([string]$Path) {
    if ((Test-Path -LiteralPath $Path -PathType Leaf) -and !(Test-Link $Path)) { [IO.File]::ReadAllText($Path) | ConvertFrom-Json }
}

# Whether this file is a link of any kind (a reparse point).
function Test-Link([string]$Path) { try { [bool]([IO.File]::GetAttributes($Path) -band 'ReparsePoint') } catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { $false } }

# Deletes the files in this folder that have these names, wildcards allowed, then the folder once it is
# empty. Links stay, and so does everything in a folder that is one or is in one. A file another
# program uses stays too, and must not keep the rest.
function Remove-Files([string]$Folder, [string[]]$Names) {
    try {
        $hold = Enter-Folder $Folder
        if (!$hold) { return }
        try {
            foreach ($file in @(Get-ChildItem -LiteralPath $Folder -Force -File)) {
                if ((Test-Link $file.FullName) -or !@($Names | Where-Object { $file.Name -like $_ })) { continue }
                try { Remove-Item -LiteralPath $file.FullName -Force } catch { Write-Output "$($file.FullName) stays: $($_.Exception.Message)" }
            }
        } finally { $hold.Dispose() }
        if (![IO.Directory]::GetFileSystemEntries($Folder)) { [IO.Directory]::Delete($Folder) }
    } catch { Write-Output "$Folder stays: $($_.Exception.Message)" }
}

# Undoes Add-Settings: the files Setup, the app and the driver wrote there, then the folders once
# nothing else is in them, and VDDPATH.
function Restore-Settings {
    if ($record.Settings) {
        Remove-Files "$settingsFolder\Logs" 'log_*.txt'
        Remove-Files $settingsFolder 'vdd_settings.xml', 'vdd_settings.xml.tmp', 'vdd_settings.xml.bak-*'
        $record.Settings = $false
    }
    Remove-Files $settingsFolder $noteName
    if ($record.VddPath) {
        if (!(Test-Path $settingsKey)) { New-Item $settingsKey -Force | Out-Null }
        Set-ItemProperty $settingsKey -Name VDDPATH -Value $record.VddPath
        $record.VddPath = ''
    }
    Save-Record
}
