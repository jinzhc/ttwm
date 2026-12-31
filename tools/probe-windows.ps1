# tools/probe-windows.ps1 — dump 所有可见顶层窗的 class + 进程名 + 矩形
# 用途：给白名单配置找准确名字（未知 app 的进程映像 basename / 窗口类名）。
# 用法：开着目标 app 跑 pwsh -File tools/probe-windows.ps1

Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public class Pr1 {
  public delegate bool EnumWindowsProc(IntPtr h, IntPtr lp);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lp);
  [DllImport("user32.dll")] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("kernel32.dll")] public static extern IntPtr OpenProcess(uint acc, bool inh, uint pid);
  [DllImport("kernel32.dll")] public static extern bool QueryFullProcessImageNameW(IntPtr h, uint flags, StringBuilder name, ref uint size);
  [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static string ProcName(uint pid) {
    IntPtr h = OpenProcess(0x1000, false, pid);
    if (h == IntPtr.Zero) return "?";
    StringBuilder sb = new StringBuilder(1024);
    uint sz = (uint)sb.Capacity;
    string r = QueryFullProcessImageNameW(h, 0, sb, ref sz) ? sb.ToString() : "?";
    CloseHandle(h);
    int i = r.LastIndexOfAny(new char[] { '\\', '/' });
    return i >= 0 ? r.Substring(i + 1) : r;
  }
}
'@
$script:rows = @()
$cb = [Pr1+EnumWindowsProc]{
  param($h, $lp)
  if (-not [Pr1]::IsWindowVisible($h)) { return $true }
  $pid = 0u
  $null = [Pr1]::GetWindowThreadProcessId($h, [ref]$pid)
  $sb = New-Object System.Text.StringBuilder 256
  $null = [Pr1]::GetClassNameW($h, $sb, 256)
  $r = New-Object Pr1+RECT
  $null = [Pr1]::GetWindowRect($h, [ref]$r)
  $script:rows += [pscustomobject]@{
    Hwnd = ("0x{0:X}" -f [int64]$h)
    Class = $sb.ToString()
    Process = [Pr1]::ProcName($pid)
    Rect = "[{0},{1}]-[{2},{3}]" -f $r.L, $r.T, $r.R, $r.B
  }
  return $true
}
$null = [Pr1]::EnumWindows($cb, [IntPtr]::Zero)
$script:rows | Sort-Object Process | Format-Table -AutoSize | Out-String -Width 200
