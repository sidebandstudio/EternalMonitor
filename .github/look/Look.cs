using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
public static class Look {
  [DllImport("shcore.dll")] static extern int SetProcessDpiAwareness(int v);
  [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr w, EnumProc p, IntPtr l);
  delegate bool EnumProc(IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out R r);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int a, out R r, int n);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
  [DllImport("user32.dll")] static extern void keybd_event(byte k, byte s, uint f, IntPtr e);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
  [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint a, uint b, IntPtr c, uint d);
  // A server has these switched off, a PC has them on.
  public static bool Animations(bool on) { return SystemParametersInfo(0x1043, 0, (IntPtr)(on ? 1 : 0), 2); }
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct Hc { public int Size; public uint Flags; public string Scheme; }
  [DllImport("user32.dll", EntryPoint="SystemParametersInfoW", CharSet=CharSet.Unicode)] static extern bool SetContrast(uint a, uint b, ref Hc c, uint d);
  public static bool Contrast(bool on) { var h = new Hc { Flags = on ? 1u : 0u, Scheme = "High Contrast Black" }; h.Size = Marshal.SizeOf(h); return SetContrast(0x43, (uint)h.Size, ref h, 3); }
  [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr w, uint id, ref Guid iid, [MarshalAs(UnmanagedType.IDispatch)] out object o);
  [DllImport("oleacc.dll", CharSet=CharSet.Unicode)] static extern uint GetRoleText(uint r, StringBuilder s, uint n);
  // What a screen reader is told.
  public static string Role(IntPtr w) {
    var iid = new Guid("618736e0-3c3d-11cf-810c-00aa00389b71"); object o; int e = AccessibleObjectFromWindow(w, 0xFFFFFFFC, ref iid, out o); if (e != 0) return "error " + e;
    Func<string, object> get = n => { try { return o.GetType().InvokeMember(n, System.Reflection.BindingFlags.GetProperty, null, o, new object[] { 0 }); } catch (Exception x) { return x.GetType().Name; } };
    var s = new StringBuilder(100); var r = get("accRole"); if (r is int) GetRoleText((uint)(int)r, s, 100);
    return s + " '" + get("accName") + "' state " + get("accState") + " does " + get("accDefaultAction");
  }
  public static void Aware() { SetProcessDpiAwareness(2); SetProcessDPIAware(); }
  public static string ClassOf(IntPtr w) { var s = new StringBuilder(200); GetClassName(w, s, 200); return s.ToString(); }
  public static string TextOf(IntPtr w) { var s = new StringBuilder(500); GetWindowText(w, s, 500); return s.ToString(); }
  public static IntPtr[] Windows() { var l = new List<IntPtr>(); EnumWindows((w, p) => { if (IsWindowVisible(w)) l.Add(w); return true; }, IntPtr.Zero); return l.ToArray(); }
  public static IntPtr[] Children(IntPtr w) { var l = new List<IntPtr>(); EnumChildWindows(w, (c, p) => { if (IsWindowVisible(c)) l.Add(c); return true; }, IntPtr.Zero); return l.ToArray(); }
  public static IntPtr Wizard() { foreach (var w in Windows()) if (ClassOf(w) == "TWizardForm" && !IsCloaked(w)) return w; return IntPtr.Zero; }
  public static R Frame(IntPtr w) { R r; if (DwmGetWindowAttribute(w, 9, out r, 16) != 0) GetWindowRect(w, out r); return r; }
  public static void Shot(IntPtr w, string file) {
    Rectangle a;
    if (w == IntPtr.Zero) a = new Rectangle(0, 0, GetSystemMetrics(0), GetSystemMetrics(1));
    else { var r = Frame(w); a = Rectangle.FromLTRB(r.L, r.T, r.Rt, r.B); }
    using (var b = new Bitmap(Math.Max(1, a.Width), Math.Max(1, a.Height))) {
      using (var g = Graphics.FromImage(b)) g.CopyFromScreen(a.Location, Point.Empty, a.Size);
      b.Save(file, ImageFormat.Png);
    }
  }
  public static void Click(int x, int y) { SetCursorPos(x, y); System.Threading.Thread.Sleep(80); mouse_event(2, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(40); mouse_event(4, 0, 0, 0, IntPtr.Zero); }
  public static void Key(byte k) { keybd_event(k, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(30); keybd_event(k, 0, 2, IntPtr.Zero); }

  // Scaling, as Windows' own Settings page does it.
  [StructLayout(LayoutKind.Sequential)] struct Luid { public uint Lo; public int Hi; }
  [StructLayout(LayoutKind.Sequential)] struct Header { public int Type; public int Size; public Luid Adapter; public uint Id; }
  [StructLayout(LayoutKind.Sequential)] struct GetScale { public Header H; public int Min, Cur, Max; }
  [StructLayout(LayoutKind.Sequential)] struct SetScale { public Header H; public int Rel; }
  [DllImport("user32.dll")] static extern int GetDisplayConfigBufferSizes(uint f, out uint p, out uint m);
  [DllImport("user32.dll")] static extern int QueryDisplayConfig(uint f, ref uint p, byte[] paths, ref uint m, byte[] modes, IntPtr t);
  [DllImport("user32.dll")] static extern int DisplayConfigGetDeviceInfo(ref GetScale g);
  [DllImport("user32.dll")] static extern int DisplayConfigSetDeviceInfo(ref SetScale g);
  static readonly int[] Steps = { 100, 125, 150, 175, 200, 225, 250, 300, 350 };
  public static string Scale(int percent) {
    uint p, m; GetDisplayConfigBufferSizes(2, out p, out m);
    var paths = new byte[p * 72]; var modes = new byte[m * 64];
    int e = QueryDisplayConfig(2, ref p, paths, ref m, modes, IntPtr.Zero);
    if (e != 0 || p == 0) return "query " + e;
    var a = new Luid { Lo = BitConverter.ToUInt32(paths, 0), Hi = BitConverter.ToInt32(paths, 4) };
    uint id = BitConverter.ToUInt32(paths, 8);
    var g = new GetScale(); g.H.Type = -3; g.H.Size = Marshal.SizeOf(g); g.H.Adapter = a; g.H.Id = id;
    int e1 = DisplayConfigGetDeviceInfo(ref g);
    var s = new SetScale(); s.H.Type = -4; s.H.Size = Marshal.SizeOf(s); s.H.Adapter = a; s.H.Id = id;
    int recommended = -g.Min; s.Rel = Array.IndexOf(Steps, percent) - recommended;
    int e2 = DisplayConfigSetDeviceInfo(ref s);
    return "get " + e1 + " min " + g.Min + " cur " + g.Cur + " max " + g.Max + " set " + e2;
  }
  [DllImport("user32.dll", CharSet=CharSet.Ansi)] static extern bool EnumDisplaySettings(string d, int i, byte[] m);
  [DllImport("user32.dll", CharSet=CharSet.Ansi)] static extern int ChangeDisplaySettings(byte[] m, int f);
  public static string Size(int w, int h) {
    var m = new byte[156]; BitConverter.GetBytes((short)156).CopyTo(m, 36);
    EnumDisplaySettings(null, -1, m);
    BitConverter.GetBytes(w).CopyTo(m, 108); BitConverter.GetBytes(h).CopyTo(m, 112);
    BitConverter.GetBytes(0x80000 | 0x100000).CopyTo(m, 40);
    return "size " + ChangeDisplaySettings(m, 1);
  }

  // A window as the app's update window has it: it writes down what Setup tells it.
  delegate IntPtr Proc(IntPtr w, uint m, IntPtr a, IntPtr b);
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct WndClass { public uint style; public Proc proc; public int a, b; public IntPtr inst, icon, cursor, brush; public string menu, name; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern ushort RegisterClass(ref WndClass c);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CreateWindowEx(int x, string c, string t, uint s, int l, int o, int w, int h, IntPtr p, IntPtr m, IntPtr i, IntPtr d);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr DefWindowProc(IntPtr w, uint m, IntPtr a, IntPtr b);
  static Proc keep; static WndClass cls;
  public static List<string> Told = new List<string>();
  public static void Updater() {
    var t = new System.Threading.Thread(() => {
      var clock = System.Diagnostics.Stopwatch.StartNew();
      keep = (w, m, a, b) => { if (m == 32769 || m == 32770) lock (Told) Told.Add(clock.ElapsedMilliseconds + " ms: " + (m == 32769 ? "step " : "files ") + a.ToInt64()); return DefWindowProc(w, m, a, b); };
      cls = new WndClass { proc = keep, name = "EternalMonitorUpdating" }; RegisterClass(ref cls);
      CreateWindowEx(0, "EternalMonitorUpdating", "EternalMonitor", 0x10CF0000, 100, 100, 500, 300, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
      System.Windows.Forms.Application.Run();
    });
    t.SetApartmentState(System.Threading.ApartmentState.STA); t.IsBackground = true; t.Start();
  }
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int a, out int v, int n);
  public static bool IsCloaked(IntPtr w) { int v; return DwmGetWindowAttribute(w, 14, out v, 4) == 0 && v != 0; }
}
