using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
public static class Film {
  [DllImport("shcore.dll")] static extern int SetProcessDpiAwareness(int v);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
  delegate bool EnumProc(IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out R r);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int a, out int v, int n);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern bool GetCursorPos(out Point p);
  [DllImport("user32.dll")] static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] static extern bool SystemParametersInfo(uint a, uint b, IntPtr c, uint d);
  [DllImport("user32.dll", CharSet=CharSet.Ansi)] static extern bool EnumDisplaySettings(string d, int i, byte[] m);
  [DllImport("user32.dll", CharSet=CharSet.Ansi)] static extern int ChangeDisplaySettings(byte[] m, int f);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SystemParametersInfoW")] static extern bool Wallpaper(uint a, uint b, string c, uint d);
  [DllImport("user32.dll")] static extern bool SetSysColors(int n, int[] what, int[] colors);
  public static void Calm() { Wallpaper(20, 0, "", 3); SetSysColors(1, new[] { 1 }, new[] { 0x1B1818 }); }
  // A server has these switched off, a PC has them on.
  public static void Ready() { SetProcessDpiAwareness(2); SystemParametersInfo(0x1043, 0, (IntPtr)1, 2); }
  public static string Size(int w, int h) {
    var m = new byte[156]; BitConverter.GetBytes((short)156).CopyTo(m, 36); EnumDisplaySettings(null, -1, m);
    BitConverter.GetBytes(w).CopyTo(m, 108); BitConverter.GetBytes(h).CopyTo(m, 112); BitConverter.GetBytes(0x180000).CopyTo(m, 40);
    return "size " + ChangeDisplaySettings(m, 0);
  }
  static string Of(IntPtr w, bool cls) { var s = new StringBuilder(300); if (cls) GetClassName(w, s, 300); else GetWindowText(w, s, 300); return s.ToString(); }
  public static IntPtr Find(string cls, string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((w, p) => { int cloaked; DwmGetWindowAttribute(w, 14, out cloaked, 4); if (found == IntPtr.Zero && cloaked == 0 && IsWindowVisible(w) && (String.IsNullOrEmpty(cls) || Of(w, true) == cls) && (String.IsNullOrEmpty(title) || Of(w, false) == title)) found = w; return true; }, IntPtr.Zero);
    return found;
  }
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr w, IntPtr a, int x, int y, int cx, int cy, uint f);
  public static void Middle(IntPtr w) { R r; GetWindowRect(w, out r); SetWindowPos(w, IntPtr.Zero, (GetSystemMetrics(0) - r.Rt + r.L) / 2, (GetSystemMetrics(1) - 48 - r.B + r.T) / 2, 0, 0, 5); }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr SendMessageTimeoutW(IntPtr w, uint m, IntPtr a, IntPtr b, uint f, uint t, out IntPtr r);
  public static void Big() { foreach (var s in new[] { new[] { 1440, 900 }, new[] { 1280, 1024 }, new[] { 1280, 960 }, new[] { 1280, 800 } }) { var said = Size(s[0], s[1]); System.Threading.Thread.Sleep(800); Console.WriteLine(s[0] + "x" + s[1] + ": " + said + ", now " + GetSystemMetrics(0) + "x" + GetSystemMetrics(1)); if (GetSystemMetrics(0) == s[0] && GetSystemMetrics(1) == s[1]) return; } }
  public static void CloseMessages() { for (int i = 0; i < 5; i++) { var w = Find("#32770", "System Properties"); if (w == IntPtr.Zero) return; IntPtr r; SendMessageTimeoutW(w, 0x111, (IntPtr)1, IntPtr.Zero, 2, 1000, out r); SendMessageTimeoutW(w, 0x10, IntPtr.Zero, IntPtr.Zero, 2, 1000, out r); System.Threading.Thread.Sleep(300); } }
  public static string Shown() { var l = new List<string>(); EnumWindows((w, p) => { int c; DwmGetWindowAttribute(w, 14, out c, 4); R r; GetWindowRect(w, out r); if (c == 0 && IsWindowVisible(w) && r.Rt - r.L > 50 && Of(w, true) != "Progman" && Of(w, true) != "Shell_TrayWnd" && Of(w, true) != "WorkerW") l.Add(Of(w, true) + " '" + Of(w, false) + "'"); return true; }, IntPtr.Zero); return String.Join(", ", l); }
  public static void Shot(string file) {
    using (var b = new Bitmap(GetSystemMetrics(0), GetSystemMetrics(1))) { using (var g = Graphics.FromImage(b)) g.CopyFromScreen(Point.Empty, Point.Empty, b.Size); b.Save(file, ImageFormat.Png); }
  }
  // The pointer goes there as a hand moves it.
  public static void Go(int x, int y) {
    Point p; GetCursorPos(out p);
    for (int i = 1; i <= 36; i++) { double t = i / 36.0, e = 1 - Math.Pow(1 - t, 3); SetCursorPos((int)(p.X + (x - p.X) * e), (int)(p.Y + (y - p.Y) * e)); System.Threading.Thread.Sleep(14); }
  }
  public static void Click() { System.Threading.Thread.Sleep(220); mouse_event(2, 0, 0, 0, IntPtr.Zero); System.Threading.Thread.Sleep(60); mouse_event(4, 0, 0, 0, IntPtr.Zero); }
}
