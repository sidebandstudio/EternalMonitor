param([string]$Path)
# Read source coordinates and target refresh from one active topology.
# Device paths identify the monitors across GDI display renumbering.
$ErrorActionPreference = 'Stop'
if (![Environment]::UserInteractive -or (Get-Process -Id $PID).SessionId -eq 0) {
    throw 'Display state must be read inside the interactive console session'
}
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class EMDisplayState {
    const uint Active = 2; // QDC_ONLY_ACTIVE_PATHS, without virtual mode indices
    const int PathSize = 72, ModeSize = 64;
    [DllImport("user32.dll")]
    static extern int GetDisplayConfigBufferSizes(uint flags, out uint paths, out uint modes);
    [DllImport("user32.dll")]
    static extern int QueryDisplayConfig(uint flags, ref uint paths, [Out] byte[] pathArray,
        ref uint modes, [Out] byte[] modeArray, IntPtr topology);
    [DllImport("user32.dll")]
    static extern int DisplayConfigGetDeviceInfo(ref Target name);
    [DllImport("user32.dll")]
    static extern int DisplayConfigGetDeviceInfo(ref Source name);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Source {
        public uint Type, Size, Low, High, Id;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Name;
    }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct Target {
        public uint Type, Size, Low, High, Id, Flags, Technology;
        public ushort Manufacturer, Product;
        public uint Connector;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string FriendlyName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DevicePath;
    }
    public class Screen {
        public string device;
        public string[] monitors;
        public bool primary, @virtual;
        public int x, y, width, height;
        public uint rotation;
        public double refresh_hz;
    }

    public static Screen[] Read() {
        for (int attempt = 0; attempt < 4; attempt++) {
            uint count, modes;
            if (GetDisplayConfigBufferSizes(Active, out count, out modes) != 0) continue;
            byte[] paths = new byte[count * PathSize], entries = new byte[modes * ModeSize];
            int status = QueryDisplayConfig(Active, ref count, paths, ref modes, entries, IntPtr.Zero);
            if (status == 122) continue; // topology changed during enumeration
            if (status != 0 || count == 0) throw new Exception("Cannot read active display configuration");
            var result = new List<Screen>();
            var sources = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            for (int i = 0; i < count; i++) {
                int p = i * PathSize;
                var src = new Source { Type = 1, Size = (uint)Marshal.SizeOf(typeof(Source)),
                    Low = BitConverter.ToUInt32(paths, p), High = BitConverter.ToUInt32(paths, p+4),
                    Id = BitConverter.ToUInt32(paths, p+8) };
                var dst = new Target { Type = 2, Size = (uint)Marshal.SizeOf(typeof(Target)),
                    Low = BitConverter.ToUInt32(paths, p+20), High = BitConverter.ToUInt32(paths, p+24),
                    Id = BitConverter.ToUInt32(paths, p+28) };
                if (BitConverter.ToInt32(paths, p+60) == 0 ||
                    DisplayConfigGetDeviceInfo(ref src) != 0 || String.IsNullOrEmpty(src.Name) ||
                    DisplayConfigGetDeviceInfo(ref dst) != 0 || String.IsNullOrEmpty(dst.DevicePath))
                    throw new Exception("A display could not be identified");
                if (!sources.Add(src.Name)) throw new Exception("A cloned display is unsafe for this test");
                uint index = BitConverter.ToUInt32(paths, p+12);
                if (index >= modes) throw new Exception("No active mode for " + src.Name);
                int m = (int)index * ModeSize;
                if (BitConverter.ToUInt32(entries,m) != 1 || BitConverter.ToUInt32(entries,m+4) != src.Id ||
                    BitConverter.ToUInt32(entries,m+8) != src.Low || BitConverter.ToUInt32(entries,m+12) != src.High)
                    throw new Exception("Source mode mismatch");
                uint n = BitConverter.ToUInt32(paths,p+48), d = BitConverter.ToUInt32(paths,p+52);
                if (n == 0 || d == 0) throw new Exception("No active refresh rate for " + src.Name);
                int x = BitConverter.ToInt32(entries,m+28), y = BitConverter.ToInt32(entries,m+32);
                string[] parts = dst.DevicePath.Split('#');
                if (parts.Length < 3 || parts[1].Length == 0) throw new Exception("Unknown display target");
                result.Add(new Screen {
                    device = src.Name, primary = x == 0 && y == 0, x = x, y = y,
                    width = BitConverter.ToInt32(entries,m+16), height = BitConverter.ToInt32(entries,m+20),
                    monitors = new[] { @"MONITOR\" + parts[1] + @"\" + dst.DevicePath },
                    @virtual = String.Equals(parts[1],"MTT1337",StringComparison.OrdinalIgnoreCase),
                    rotation = BitConverter.ToUInt32(paths,p+40), refresh_hz = Math.Round((double)n / d, 4)
                });
            }
            return result.ToArray();
        }
        throw new Exception("Display configuration did not settle");
    }
}
'@
$screens = @([EMDisplayState]::Read())
$state = [ordered]@{session = (Get-Process -Id $PID).SessionId; screens = $screens}
if (!$Path) { return $state }
New-Item -ItemType Directory -Force (Split-Path $Path -Parent) | Out-Null
[IO.File]::WriteAllText($Path, ($state | ConvertTo-Json -Depth 4 -Compress), (New-Object Text.UTF8Encoding($false)))
Write-Output "Display state: $Path screens=$($screens.Count)"
