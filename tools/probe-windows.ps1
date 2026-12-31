# tools/probe-windows.ps1 — dump 所有可见顶层窗的 class + 进程名 + 矩形
# 用途：给白名单配置找准确名字（未知 app 的进程映像 basename / 窗口类名）。
# 用法：开着目标 app 跑 pwsh -File tools/probe-windows.ps1
# 实现注意：枚举/取名全在 C# 内完成（PowerShell 委托 + StringBuilder 的
# 编组层会截断字符串——2026-12-31 实测 class 只剩首字符），PS 只打印。

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Text;
using System.Runtime.InteropServices;
public class Pr2 {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lp);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint acc, bool inh, uint pid);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool QueryFullProcessImageNameW(IntPtr h, uint flags, StringBuilder name, ref uint size);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  delegate bool EnumWindowsProc(IntPtr h, IntPtr lp);

  static string ProcName(uint pid) {
    IntPtr h = OpenProcess(0x1000, false, pid);
    if (h == IntPtr.Zero) return "?";
    StringBuilder sb = new StringBuilder(1024);
    uint sz = (uint)sb.Capacity;
    string r = QueryFullProcessImageNameW(h, 0, sb, ref sz) ? sb.ToString() : "?";
    CloseHandle(h);
    int i = r.LastIndexOfAny(new char[] { '\\', '/' });
    return i >= 0 ? r.Substring(i + 1) : r;
  }

  public static string[] Dump() {
    List<string> outp = new List<string>();
    EnumWindows(delegate(IntPtr h, IntPtr lp) {
      if (!IsWindowVisible(h)) return true;
      uint pid; GetWindowThreadProcessId(h, out pid);
      StringBuilder cls = new StringBuilder(256);
      GetClassNameW(h, cls, 256);
      RECT r; GetWindowRect(h, out r);
      outp.Add(string.Format("hwnd=0x{0:X}  class={1,-40} process={2,-24} rect=[{3},{4}]-[{5},{6}]",
          (long)h, cls.ToString(), ProcName(pid), r.L, r.T, r.R, r.B));
      return true;
    }, IntPtr.Zero);
    return outp.ToArray();
  }
}
'@
[Pr2]::Dump() | Sort-Object
