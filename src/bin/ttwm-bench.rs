//! ttwm-bench — 「无闪屏 <16ms」红线实测工具。
//!
//! 流程：启动 count 个 Windows Terminal 窗口 → 用 ttwm::layout 算规范分区 →
//! 一帧内对全部窗口一次性 SetWindowPos 应用 → 报耗时；矩形未变的第二遍
//! 应零摆位（幂等）。
//!
//! 安全边界：只创建、只移动、只关闭**自己启动的**窗口（标题含 ttwm-bench），
//! 绝不触碰既有窗口（包括用户正在用的终端）。
//!
//! 用法：
//!   ttwm-bench                 启动 9 窗并实测
//!   ttwm-bench --count 5       5 窗实测
//!   ttwm-bench --close         关闭本 bench 创建的窗口（WM_CLOSE，尽力而为）
//!   ttwm-bench --relayout      对既有 bench 窗口做热路径实测（同步 vs 异步）
//!   ttwm-bench --list          只列出现有 WT 窗口并退出
//!
//! 注意：测量前应停掉其它 WM（GlazeWM），否则它会跟摆位打架。

use std::cell::RefCell;
use std::ffi::c_void;
use std::process::Command;
use std::time::{Duration, Instant};

type HWND = isize;
type WPARAM = usize;
type LPARAM = isize;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn EnumWindows(cb: Option<unsafe extern "system" fn(HWND, LPARAM) -> i32>, lparam: LPARAM) -> i32;
    fn GetClassNameW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    fn GetWindow(hwnd: HWND, cmd: u32) -> HWND;
    fn SystemParametersInfoW(action: u32, param: u32, pv: *mut c_void, winini: u32) -> i32;
    fn SetProcessDpiAwarenessContext(ctx: *mut c_void) -> i32;
    fn PostMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> i32;
    fn GetWindowRect(hwnd: HWND, rc: *mut RECT) -> i32;
}

const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
const SPI_GETWORKAREA: u32 = 0x0030;
const WM_CLOSE: u32 = 0x0010;
const GW_OWNER: u32 = 4;
const WT_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
const BENCH_TITLE: &str = "ttwm-bench";

thread_local! {
    static FOUND: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn enum_cb(hwnd: HWND, _l: LPARAM) -> i32 {
    if GetWindow(hwnd, GW_OWNER) != 0 {
        return 1; // 非顶层，跳过
    }
    let mut buf = [0u16; 256];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 256);
    if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == WT_CLASS {
        FOUND.with(|f| f.borrow_mut().push(hwnd));
    }
    1
}

fn list_wt_windows() -> Vec<HWND> {
    FOUND.with(|f| f.borrow_mut().clear());
    unsafe {
        EnumWindows(Some(enum_cb), 0);
    }
    FOUND.with(|f| f.borrow().clone())
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), 512) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn primary_work_area() -> ttwm::layout::WorkArea {
    let mut rc = RECT::default();
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rc as *mut RECT as *mut c_void, 0);
    }
    ttwm::layout::WorkArea {
        x: rc.left,
        y: rc.top,
        w: rc.right - rc.left,
        h: rc.bottom - rc.top,
    }
}

/// 启动一个 WT 窗口（无害命令：cmd 停在提示符；标题 ttwm-bench 便于识别）。
/// 返回新窗口的 HWND；三种语法依次尝试，各等至多 4 秒。
fn launch_one() -> Option<HWND> {
    let candidates: [&[&str]; 3] = [
        &["-w", "new", "cmd", "/k", "title ttwm-bench"],
        &["cmd", "/k", "title ttwm-bench"],
        &["-w", "new", "pwsh", "-NoLogo", "-NoExit"],
    ];
    for args in candidates {
        let before = list_wt_windows();
        if Command::new("wt.exe").args(args).spawn().is_err() {
            continue;
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(100));
            let now = list_wt_windows();
            if let Some(nw) = now.iter().find(|h| !before.contains(h)) {
                return Some(*nw);
            }
        }
    }
    None
}

fn bench_windows() -> Vec<HWND> {
    list_wt_windows()
        .into_iter()
        .filter(|h| window_title(*h).contains(BENCH_TITLE))
        .collect()
}

fn set_pos(h: HWND, r: &ttwm::layout::Rect, async_: bool) {
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    if async_ {
        flags |= SWP_ASYNCWINDOWPOS;
    }
    unsafe {
        SetWindowPos(h, 0, r.x, r.y, r.w, r.h, flags);
    }
}

fn rect_matches(h: HWND, r: &ttwm::layout::Rect) -> bool {
    let mut rc = RECT::default();
    unsafe {
        GetWindowRect(h, &mut rc);
    }
    rc.left == r.x && rc.top == r.y && (rc.right - rc.left) == r.w && (rc.bottom - rc.top) == r.h
}

/// 热路径实测（窗口已存在、已有表面）：打乱 → 规范重排，
/// 对比同步（阻塞发出方）与异步 SWP_ASYNCWINDOWPOS（发出即返，轮询收敛）。
fn relayout_mode() {
    let wins = bench_windows();
    if wins.is_empty() {
        eprintln!("no ttwm-bench windows found; run `ttwm-bench` first");
        std::process::exit(1);
    }
    let n = wins.len();
    let wa = primary_work_area();
    let canonical = ttwm::layout::to_pixels(&ttwm::layout::slots(n), &wa);
    println!("== ttwm-bench --relayout (warm) ==");
    println!("windows: {n}; work area: {}x{}", wa.w, wa.h);

    let scramble = |off: i32| -> Vec<ttwm::layout::Rect> {
        (0..n)
            .map(|i| ttwm::layout::Rect {
                x: wa.x + off + i as i32 * 12,
                y: wa.y + off,
                w: 320,
                h: 200,
            })
            .collect()
    };

    // 第一轮：同步（模拟「WM 线程亲自等每个窗口挪完」）
    let sc1 = scramble(20);
    for (i, &h) in wins.iter().enumerate() {
        set_pos(h, &sc1[i], false);
    }
    std::thread::sleep(Duration::from_millis(500));

    let t0 = Instant::now();
    for (i, &h) in wins.iter().enumerate() {
        set_pos(h, &canonical[i], false);
    }
    let sync_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // 第二轮：异步发出 + 轮询收敛
    let sc2 = scramble(40);
    for (i, &h) in wins.iter().enumerate() {
        set_pos(h, &sc2[i], false);
    }
    std::thread::sleep(Duration::from_millis(500));

    let t0 = Instant::now();
    for (i, &h) in wins.iter().enumerate() {
        set_pos(h, &canonical[i], true);
    }
    let issue_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let poll_start = Instant::now();
    let mut converged;
    loop {
        converged = wins
            .iter()
            .zip(canonical.iter())
            .filter(|(&h, r)| rect_matches(h, r))
            .count();
        if converged == n || poll_start.elapsed() > Duration::from_millis(1000) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let converge_ms = poll_start.elapsed().as_secs_f64() * 1000.0;

    println!("  sync  re-tile:  {sync_ms:.3} ms  (阻塞发出方全程)");
    println!("  async issue:    {issue_ms:.3} ms  (WM 侧发出即返)");
    println!("  async converge: {converged}/{n} windows in {converge_ms:.1} ms");
    println!(
        "verdict(async): {}  (issue {:.3} ms vs budget <16 ms)",
        if issue_ms < 16.0 { "PASS" } else { "FAIL" },
        issue_ms
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Per-Monitor V2 DPI 感知：保证工作区与坐标都是物理像素
    unsafe {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
        SetProcessDpiAwarenessContext((-4isize) as *mut c_void);
    }

    if args.iter().any(|a| a == "--list") {
        for h in list_wt_windows() {
            println!("{h:#X}  {}", window_title(h));
        }
        return;
    }
    if args.iter().any(|a| a == "--rects") {
        for h in list_wt_windows() {
            let mut rc = RECT::default();
            unsafe {
                GetWindowRect(h, &mut rc);
            }
            println!(
                "{h:#X}  [{},{}]-[{},{}]  {}x{}  \"{}\"",
                rc.left,
                rc.top,
                rc.right,
                rc.bottom,
                rc.right - rc.left,
                rc.bottom - rc.top,
                window_title(h)
            );
        }
        return;
    }
    if args.iter().any(|a| a == "--close") {
        let mut closed = 0;
        for h in list_wt_windows() {
            if window_title(h).contains(BENCH_TITLE) {
                unsafe {
                    PostMessageW(h, WM_CLOSE, 0, 0);
                }
                closed += 1;
            }
        }
        println!("sent WM_CLOSE to {closed} bench window(s)");
        return;
    }

    if args.iter().any(|a| a == "--relayout") {
        relayout_mode();
        return;
    }

    let count: usize = args
        .windows(2)
        .position(|w| w[0] == "--count")
        .and_then(|i| args.get(i + 1).and_then(|s| s.parse().ok()))
        .unwrap_or(9);

    let wa = primary_work_area();
    println!("== ttwm-bench ==");
    println!("work area (primary): {}x{} @ ({},{})", wa.w, wa.h, wa.x, wa.y);
    println!("target count: {count}");

    // 1) 创建窗口（只动自己创建的）
    let mut created: Vec<HWND> = Vec::new();
    let mut failed = 0;
    for i in 0..count {
        match launch_one() {
            Some(h) => created.push(h),
            None => {
                failed += 1;
                eprintln!("launch #{i}: failed (tried all syntaxes)");
            }
        }
    }
    let n = created.len();
    if n == 0 {
        eprintln!("no windows created; abort");
        std::process::exit(1);
    }
    println!(
        "windows: {n} created{}",
        if failed > 0 {
            format!(" ({failed} launch failed)")
        } else {
            String::new()
        }
    );

    // 2) 布局计算（纯函数）
    let t0 = Instant::now();
    let slots = ttwm::layout::slots(n);
    let rects = ttwm::layout::to_pixels(&slots, &wa);
    let layout_us = t0.elapsed().as_micros();

    // 3) pass 1：一帧内全部应用（同步 SetWindowPos，含目标进程处理时间）
    const FLAGS: u32 = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    let mut applied: Vec<ttwm::layout::Rect> = Vec::with_capacity(n);
    let mut per_win_us: Vec<u128> = Vec::with_capacity(n);
    let t0 = Instant::now();
    for (i, &h) in created.iter().enumerate() {
        let r = rects[i];
        let tw = Instant::now();
        unsafe {
            SetWindowPos(h, 0, r.x, r.y, r.w, r.h, FLAGS);
        }
        per_win_us.push(tw.elapsed().as_micros());
        applied.push(r);
    }
    let pass1 = t0.elapsed();

    // 4) pass 2：幂等——矩形未变应零摆位
    let t0 = Instant::now();
    let mut placements2 = 0;
    for (i, &h) in created.iter().enumerate() {
        if applied.get(i) != Some(&rects[i]) {
            unsafe {
                SetWindowPos(h, 0, rects[i].x, rects[i].y, rects[i].w, rects[i].h, FLAGS);
            }
            placements2 += 1;
        }
    }
    let pass2 = t0.elapsed();

    // 5) 报告
    let max_us = per_win_us.iter().max().copied().unwrap_or(0);
    let p1_ms = pass1.as_secs_f64() * 1000.0;
    println!("layout compute:   {:.3} ms   (budget <1 ms)", layout_us as f64 / 1000.0);
    println!(
        "pass 1 ({} SetWindowPos, single frame): {:.3} ms total, max window {:.3} ms",
        n,
        p1_ms,
        max_us as f64 / 1000.0
    );
    println!("  per-window (us): {:?}", per_win_us);
    println!(
        "pass 2 (idempotent): {placements2} placements, {:.3} ms",
        pass2.as_secs_f64() * 1000.0
    );
    println!(
        "verdict: {}  (pass1 {:.3} ms vs budget <16 ms)",
        if p1_ms < 16.0 { "PASS" } else { "FAIL" },
        p1_ms
    );
    println!(
        "note: bench windows titled '{}' are still on screen; clean up with `ttwm-bench --close`",
        BENCH_TITLE
    );
}