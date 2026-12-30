# Shared C# for the pattern window and its screenshot. Windows can give a
# physical screen a new GDI name when it enables the virtual display.
@'
public static class EMVirtualMonitor {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct DisplayDevice {
        public int Size;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Name;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Description;
        public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Id;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Key;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern bool EnumDisplayDevices(string display, uint index, ref DisplayDevice device, uint flags);

    public static bool IsVirtual(string name) {
        // Require one active MTT monitor. A clone also showing the image
        // on a physical monitor is never a valid pattern target.
        bool found = false;
        DisplayDevice device = new DisplayDevice();
        device.Size = Marshal.SizeOf(device);
        for (uint index = 0; EnumDisplayDevices(name, index, ref device, 0); index++) {
            if ((device.Flags & 1) == 0) continue;
            if (found || String.IsNullOrEmpty(device.Id) ||
                !device.Id.StartsWith(@"MONITOR\MTT1337\", StringComparison.OrdinalIgnoreCase)) return false;
            found = true;
        }
        return found;
    }
}
'@
