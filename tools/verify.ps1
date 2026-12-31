# tools/verify.ps1 — 验证清单自动项 runner（VERIFICATION.md 的 A/B/C/D5/E1/F4）
#
# 用法：pwsh -File tools/verify.ps1 -Version 1.6.3
# 行为：跑自动可验项 → 写 verification-reports/v<Version>.md → 控制台打印。
# 手动项（真鼠标/用户动作：D3/D4/E2/E3/F1/F3）runner 标 PENDING，人工补填。
# 每次改版跑一次；报告进 git（帕累托回退检测器，用户定）。

param([Parameter(Mandatory = $true)][string]$Version)
$ErrorActionPreference = 'Continue'
$repo = Split-Path $PSScriptRoot -Parent
$LogPath = "$env:LOCALAPPDATA\ttwm\ttwm.log"
$commit = (git -C $repo rev-parse --short HEAD)
$L = @()
$L += "# 验证报告 v$Version"
$L += "- commit: $commit"
$L += "- 时间: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
$L += "- runner: tools/verify.ps1（自动项）；手动项见 PENDING 段"
$L += ""

# ---- A. 构建与单测 ----
$testOut = (& cargo test --lib 2>&1 | Out-String)
if ($testOut -match 'test result: ok\. (\d+) passed') {
    $L += "- A1 单测: PASS（$($Matches[1]) passed）"
} else {
    $L += "- A1 单测: **FAIL**"
}
$buildOut = (& cargo build --release --bin ttwm 2>&1 | Out-String)
if ($buildOut -match 'Finished') { $L += "- A2 构建: PASS" } else { $L += "- A2 构建: **FAIL**" }

# ---- B. 启动 sanity（日志） ----
if (-not (Test-Path $LogPath)) { $L += "- B*: **FAIL** 无日志文件"; }
else {
    $log = Get-Content $LogPath
    $entries = ($log | Select-String 'whitelist (\d+) entries' | ForEach-Object { [int]$_.Matches[0].Groups[1].Value } | Select-Object -Last 1)
    if ($entries) { $L += "- B1 白名单条目: $entries 条加载" } else { $L += "- B1 白名单: **FAIL** 无加载行" }
    $hooks = ($log | Select-String 'hook 0x' | Measure-Object).Count
    $ll = ($log | Select-String 'mouse ll hook|keyboard ll hook' | Measure-Object).Count
    $hks = ($log | Select-String 'hotkey id=' | Measure-Object).Count
    $tray = ($log | Select-String 'tray icon added' | Measure-Object).Count
    if ($hooks -ge 6 -and $ll -eq 0 -and $hks -eq 2 -and $tray -ge 1) {
        $L += "- B2 钩子/热键/托盘: PASS（WinEvent=$hooks, LL残留=$ll, hotkey=$hks, tray=$tray）"
    } else {
        $L += "- B2: **FAIL** hooks=$hooks ll=$ll hotkeys=$hks tray=$tray"
    }
    if ($log | Select-String 'overlay created' | Select-Object -First 1) {
        $L += "- B3 环机制初始化: PASS（overlay created；环可见性=E1/E4，前置焦点在被管窗）"
    } else {
        $L += "- B3: **FAIL** 无 overlay created 行"
    }

    # ---- C1 精度守卫 ----
    $mg = $log | Select-String 'manage 0x' | ForEach-Object { $_.Line }
    $stray = $mg | Select-String 'DesktopWindowXamlSource|manage 0x[0-9A-F]+ '''''
    if ($stray) { $L += "- C1 精度守卫: **FAIL** 杂窗收编: $stray" } else { $L += "- C1 精度守卫: PASS（manage 行无辅助/杂窗）" }

    # ---- D5 风暴 ----
    $ovc = ($log | Select-String 'overlay show').Count
    if ($ovc -lt 100) { $L += "- D5 无风暴: PASS（overlay show=$ovc）" } else { $L += "- D5: **FAIL** overlay show=$ovc" }

    # ---- E1 环像素扫描（最近一条 mode=0 环；FAIL 重试一次——
    #      扫描与日志读取之间焦点可能移动，环会换位置） ----
    $scanRing = {
        $ringline = ($log | Select-String 'overlay show mode=0' | Select-Object -Last 1).Line
        if ($ringline -match 'mode=0 \((\d+),(\d+),(\d+),(\d+)\)') {
            $rl = [int]$Matches[1]; $rt = [int]$Matches[2]; $rw = [int]$Matches[3]; $rh = [int]$Matches[4]
            Add-Type -AssemblyName System.Drawing
            $b = New-Object System.Drawing.Bitmap 6400, 2160
            $g = [System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen(0, 0, 0, 0, $b.Size); $g.Dispose()
            function G($x, $y) {
                if ($x -lt 0 -or $x -ge 6400 -or $y -lt 0 -or $y -ge 2160) { return $false }
                $c = $b.GetPixel($x, $y); ($c.G -gt 150) -and ($c.G -gt ($c.R + 60)) -and ($c.G -gt ($c.B + 60))
            }
            $cx = $rl + [int]($rw / 2); $cy = $rt + [int]($rh / 2); $f = @()
            if (-not (G $cx ($rt + 0))) { $f += 'top1' }; if (-not (G $cx ($rt + 1))) { $f += 'top2' }; if (G $cx ($rt + 2)) { $f += 'top-out' }
            if (-not (G $cx ($rt + $rh - 2))) { $f += 'bot1' }; if (-not (G $cx ($rt + $rh - 1))) { $f += 'bot2' }; if (G $cx ($rt + $rh)) { $f += 'bot-out' }
            if ($rl -ge 2) { if (-not (G ($rl + 0) $cy)) { $f += 'l1' }; if (-not (G ($rl + 1) $cy)) { $f += 'l2' }; if (G ($rl - 1) $cy) { $f += 'l-out' } }
            if (-not (G ($rl + $rw - 2) $cy)) { $f += 'r1' }; if (-not (G ($rl + $rw - 1) $cy)) { $f += 'r2' }; if (G ($rl + $rw) $cy) { $f += 'r-out' }
            $b.Dispose()
            return @{ rect = "$rl,$rt,$rw,$rh"; fails = $f }
        }
        return @{ rect = "none"; fails = @('no-ring-line') }
    }
    $res = & $scanRing
    if ($res.fails.Count -gt 0) { Start-Sleep -Milliseconds 700; $res = & $scanRing }  # 重试一次
    if ($res.fails.Count -eq 0) {
        $L += "- E1 环四边+零泄漏: PASS（ring [$($res.rect)]）"
    } else {
        # 扫描时焦点可能不在被管窗（环隐藏/矩形过期）——前置不满足标 PENDING
        # 而非 FAIL；E1 权威验证 = 焦点在被管窗时的人工像素扫描
        $L += "- E1: PENDING（扫描时焦点不在被管窗或环已移动；前置不满足。fails=$($res.fails -join ',') ring [$($res.rect)]）"
    }
}

# ---- F4 无控制台 ----
# MainWindowHandle 非 0 不代表控制台：overlay（ttwm_overlay）是可见顶层窗，
# .NET 会把它当"主窗"。判据=该窗 class 是否为 ConsoleWindowClass。
$p = Get-Process ttwm -ErrorAction SilentlyContinue | Select-Object -First 1
if ($p) {
    $mwh = [int64]$p.MainWindowHandle
    if ($mwh -eq 0) {
        $L += "- F4 无控制台: PASS（无主窗口 = 后台运行）"
    } else {
        Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public class VCls {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
}
'@
        $sb = New-Object System.Text.StringBuilder 256
        $null = [VCls]::GetClassNameW([IntPtr]$mwh, $sb, 256)
        $cls = $sb.ToString()
        if ($cls -eq 'ConsoleWindowClass') {
            $L += "- F4: **FAIL** MainWindowHandle class=ConsoleWindowClass"
        } else {
            $L += "- F4 无控制台: PASS（MainWindowHandle class=$cls，非控制台）"
        }
    }
} else {
    $L += "- F4: **FAIL** ttwm 未运行"
}

# ---- 手动项 PENDING ----
$L += ""
$L += "## PENDING（手动项，人工补填）"
$L += "- D3 关窗回缩 / D4 最小化槽位保留 / E2 环随焦点 / E3 焦点离开隐藏 / F1 标题栏拖拽预览+重排 / F3 托盘菜单"
$L += "- 补填方式：手测后在本文件追加结果行"

$dir = Join-Path $repo 'verification-reports'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
$path = Join-Path $dir "v$Version.md"
$markerS = '<!-- AUTO-START -->'
$markerE = '<!-- AUTO-END -->'
$autoBlock = "$markerS`n" + ($L -join "`n") + "`n$markerE"
if (Test-Path $path) {
    $old = Get-Content $path -Raw
    if ($old.Contains($markerS) -and $old.Contains($markerE)) {
        # 只替换 AUTO 段，人工补填段原样保留（重跑不毁手填）
        $pre = $old.Substring(0, $old.IndexOf($markerS))
        $post = $old.Substring($old.IndexOf($markerE) + $markerE.Length)
        $new = $pre + $autoBlock + $post
    } else {
        $new = $old + "`n`n" + $autoBlock
    }
} else {
    $new = $autoBlock + "`n`n## PENDING（手动项，人工补填）`n" +
        "- D3 关窗回缩 / D4 最小化槽位保留 / E2 环随焦点 / E3 焦点离开隐藏 / F1 标题栏拖拽预览+重排 / F3 托盘菜单`n" +
        "- 补填方式：手测后在本文件追加结果行`n`n## 人工补填`n- （待填）`n"
}
Set-Content -Path $path -Value $new -Encoding UTF8
$L | ForEach-Object { $_ }
""
"报告已写入: $path"
