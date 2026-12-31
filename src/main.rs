//! twm — 轻量高性能 Windows 平铺窗口管理器（入口 / Win32 后端）。
//! 规格：AGENTS.md v2.1；布局语义全在 `twm::layout`（纯函数，17 单测钉死）。
//!
//! 架构：
//!   SetWinEventHook(SHOW/DESTROY/LOCATIONCHANGE/MOVESIZEEND/FOREGROUND)
//!     → 事件队列（全局 Mutex）+ PostMessage 唤醒消息窗
//!     → WM_APP_TICK 时 drain：更新状态（排名序/被管集）→ normalize 脏屏
//!   normalize：排名 → slots → to_pixels → 幂等跳过未变 → 异步 SetWindowPos
//!
//! v1.1 (2026-12-31)：聚焦窗绿框（DWMWA_BORDER_COLOR）；帧校准消隙（窗口矩形按
//! DWMWA_EXTENDED_FRAME_BOUNDS 内缩展开，可见间隙归零）；Win+/ 意图屏（3 秒内
//! 入局的新窗强制归意图屏，解决"开在哪块屏"）。
//!
//! v1 边界（规格见 AGENTS.md）：
//!   - 白名单暂硬编码 WT 类名（配置化是下一版）
//!   - 热键：Win+/ 新终端、Alt+方向 移焦、Alt+Shift+Q 退出；注册失败仅记日志（无 LL 兜底）
//!   - 最小化/最大化 = 槽位保留（跳过摆位，还原自动回槽）；创建即最大化 = 自动还原入局
//!   - 跨屏拖动 = 用户主动离场（移出布局，落点浮动）
//!   - 单实例 = TCP 端口守卫（静默退出第二个实例）
//!   未做：真全屏（非最大化）特判、托盘图标
//!
//! v1.3 (2026-12-31)：无控制台后台运行（windows subsystem）+ 通知区常驻托盘
//! （右键菜单：打开日志/退出）+ 日志落盘（%LOCALAPPDATA%\twm\twm.log）+
//! 拖动目标预览（拖动中 overlay 半透明高亮落点分区）。

#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateSolidBrush, DeleteObject, EndPaint, EnumDisplayMonitors,
    FillRect, GetMonitorInfoW, HBRUSH, HDC, HMONITOR, InvalidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, PAINTSTRUCT, UpdateWindow,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, VK_DOWN, VK_LEFT, VK_OEM_2, VK_Q,
    VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use twm::layout::{self, WorkArea};

// ---------------------------------------------------------------- 日志
// v1.3：windows subsystem 无控制台 → 日志落盘（每会话截断重写；崩溃取证靠
// 当次日志 + PDB）。托盘"打开日志"直接取该文件。
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn log_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    base.join("twm").join("twm.log")
}

fn log_write(msg: String) {
    let mut g = LOG_FILE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let p = log_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // 每会话截断重写：崩溃留下当次现场；历史不保留（取证靠 PDB）
        *g = std::fs::File::create(&p).ok();
    }
    if let Some(f) = g.as_mut() {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
        let _ = f.flush();
    }
}

macro_rules! tlog {
    ($($arg:tt)*) => { log_write(format!($($arg)*)) };
}

// 原始 FFI：仅此一函数，避开 windows-rs 的 feature/类型摩擦。
#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
}

type H = isize; // 窗口句柄（裸值）

/// isize 裸句柄 -> windows-rs HWND（HWND 字段是 *mut c_void）
fn hw(h: H) -> HWND {
    HWND(h as *mut std::ffi::c_void)
}

/// v1 白名单：Windows Terminal 窗口类（wt.exe 只是启动器）。配置化是下一版。
const WT_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";
const VK_LBUTTON_RAW: i32 = 0x01;
const VK_MENU_RAW: i32 = 0x12; // Alt（PowerToys 式 Alt+drag 用）

const WM_APP_TICK: u32 = 0x8001; // WM_APP + 1
const WM_TRAY: u32 = 0x8003; // 托盘回调（uCallbackMessage）
const TRAY_ID: u32 = 1;
const MENU_LOG: u32 = 101;
const MENU_EXIT: u32 = 100;

const HK_LEFT: i32 = 1;
const HK_RIGHT: i32 = 2;
const HK_UP: i32 = 3;
const HK_DOWN: i32 = 4;
const HK_WIN_SLASH: i32 = 5;
const HK_QUIT: i32 = 6;

// ---------------------------------------------------------------- 状态

struct MonitorState {
    mrect: RECT,
    wa: WorkArea,
    order: Vec<H>, // 排名序（创建序 + 拖动编辑）
}

struct State {
    monitors: Vec<MonitorState>,
    managed: HashMap<H, usize>, // hwnd -> 屏索引
    last_focus: Option<H>,
    focus_managed: bool, // 当前前台是否为被管窗口（绿框自愈依据）
    intent: Option<(usize, std::time::Instant)>, // Win+/ 意图屏（3 秒内有效）
    // 拖动落点（竞态免疫）：LMB 按住期间 LOCATIONCHANGE 实时记录窗口矩形，
    // MOVESIZEEND 用记录值判落点。原因：拖动末次 LOCATIONCHANGE 的 drain 可能
    // 在按键已释放后跑 normalize 把窗口吸回原槽——MOVESIZEEND 到达时活矩形
    // 已不是落点（2026-12-31 实测：所有落点被判成原槽，拖动重排看似失效）
    drag_rect: Option<(H, (i32, i32, i32, i32))>, // (hwnd, left, top, w, h)
    // 拖动预览：正在被拖的窗口（MOVESIZESTART..END 之间）；drain 尾部据此
    // 把 overlay 切成"落点分区半透明高亮"模式（用户放手前看得见去向）
    drag_preview: Option<H>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static QUEUE: Mutex<Vec<(u32, H)>> = Mutex::new(Vec::new());
static PENDING: AtomicBool = AtomicBool::new(false);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static MON_LIST: RefCell<Vec<(RECT, WorkArea)>> = const { RefCell::new(Vec::new()) };
    static SCAN_LIST: RefCell<Vec<H>> = const { RefCell::new(Vec::new()) };
}

fn with_state(f: impl FnOnce(&mut State)) {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = g.as_mut() {
        f(st);
    }
}

// ---------------------------------------------------------------- Win32 事件回调

unsafe extern "system" fn win_event_cb(
    hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    dw_event_thread: u32,
    dw_ms_time: u32,
) {
    // panic 不得穿越 FFI 边界（否则 fastfail abort，整个 WM 猝死）
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        win_event_cb_inner(hook, event, hwnd, id_object, id_child, dw_event_thread, dw_ms_time)
    }));
    if r.is_err() {
        tlog!("[twm] PANIC in win_event_cb (event={event:#x}) — swallowed, WM survives");
    }
}

unsafe extern "system" fn win_event_cb_inner(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _dw_event_thread: u32,
    _dw_ms_time: u32,
) {
    if id_object != 0 {
        return; // 只关心窗口级事件
    }
    let h = hwnd.0 as isize;
    if h == 0 {
        return;
    }
    // overlay 自己的位置变化不进队列（否则 drain→show→SetWindowPos→LOCATIONCHANGE
    // →drain 自激风暴，2026-12-31 实测每秒数百次）
    if h == OVERLAY_HWND.load(Ordering::Acquire) {
        return;
    }
    enqueue_event(event, h);
}

/// 入队 + 唤醒消息泵（WinEvent 回调与 Alt+drag 钩子共用）
unsafe fn enqueue_event(ev: u32, h: H) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push((ev, h));
    if !PENDING.swap(true, Ordering::AcqRel) {
        let m = MAIN_HWND.load(Ordering::Acquire);
        if m != 0 {
            let _ = PostMessageW(Some(hw(m)), WM_APP_TICK, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn mon_cb(hm: HMONITOR, _dc: HDC, _rect: *mut RECT, _data: LPARAM) -> BOOL {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    if GetMonitorInfoW(hm, &mut mi).as_bool() {
        let wa = WorkArea {
            x: mi.rcWork.left,
            y: mi.rcWork.top,
            w: mi.rcWork.right - mi.rcWork.left,
            h: mi.rcWork.bottom - mi.rcWork.top,
        };
        MON_LIST.with(|m| m.borrow_mut().push((mi.rcMonitor, wa)));
    }
    BOOL(1)
}

unsafe extern "system" fn scan_cb(hwnd: HWND, _data: LPARAM) -> BOOL {
    SCAN_LIST.with(|s| s.borrow_mut().push(hwnd.0 as isize));
    BOOL(1)
}

// ---------------------------------------------------------------- 小工具

unsafe fn window_rect(h: H) -> RECT {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let _ = GetWindowRect(hw(h), &mut rc);
    rc
}

unsafe fn window_center(h: H) -> POINT {
    let rc = window_rect(h);
    POINT {
        x: rc.left + (rc.right - rc.left) / 2,
        y: rc.top + (rc.bottom - rc.top) / 2,
    }
}

/// 逐窗不可见边框内缩 (l, t, r, b) = 窗口矩形 - DWM 扩展帧边界。
/// 失败或异常时返回全零（退化为不校准）。
unsafe fn ext_bounds(h: H) -> Option<RECT> {
    let mut ext = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = DwmGetWindowAttribute(
        hw(h),
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut ext as *mut RECT as *mut std::ffi::c_void,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok();
    if ok && ext.right > ext.left && ext.bottom > ext.top {
        Some(ext)
    } else {
        None
    }
}

unsafe fn frame_insets(h: H) -> (i32, i32, i32, i32) {
    let win = window_rect(h);
    match ext_bounds(h) {
        None => (0, 0, 0, 0),
        Some(e) => (
            e.left - win.left,
            e.top - win.top,
            win.right - e.right,
            win.bottom - e.bottom,
        ),
    }
}

unsafe fn win_title(h: H) -> String {
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(hw(h), &mut buf);
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize]).chars().take(40).collect()
    } else {
        String::new()
    }
}

unsafe fn class_of(h: H) -> String {
    let mut buf = [0u16; 256];
    let n = GetClassNameW(hw(h), &mut buf);
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

/// 白名单 + 顶层判定（v1：硬编码 WT 类名）
unsafe fn is_whitelist_top_level(h: H) -> bool {
    if GetWindow(hw(h), GW_OWNER).map_or(false, |o| o.0 as isize != 0) {
        return false; // 有 owner = 非顶层
    }
    class_of(h) == WT_CLASS
}

unsafe fn monitor_index_of(st: &State, h: H) -> usize {
    let c = window_center(h);
    monitor_index_of_point(st, c)
}

unsafe fn monitor_index_of_point(st: &State, c: POINT) -> usize {
    let hm = MonitorFromPoint(c, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    if GetMonitorInfoW(hm, &mut mi).as_bool() {
        for (i, m) in st.monitors.iter().enumerate() {
            if mi.rcMonitor.left == m.mrect.left
                && mi.rcMonitor.top == m.mrect.top
                && mi.rcMonitor.right == m.mrect.right
                && mi.rcMonitor.bottom == m.mrect.bottom
            {
                return i;
            }
        }
    }
    0
}

// ---------------------------------------------------------------- 布局核心

/// 对一屏做规范化摆位：自愈幂等（比对实际矩形而非记忆）+ 异步 + 跳过临时离开者。
unsafe fn normalize(st: &mut State, mi: usize) {
    let Some(mon) = st.monitors.get_mut(mi) else { return };
    let n = mon.order.len();
    if n == 0 {
        return;
    }
    let rects = layout::to_pixels(&layout::slots(n), &mon.wa);
    // 左键按住 = 用户正在拖动：不与用户抢摆位，等 MOVESIZEEND 统一处理
    let lmb_down = (GetAsyncKeyState(VK_LBUTTON_RAW) as u16 & 0x8000) != 0;
    for (i, &h) in mon.order.iter().enumerate() {
        let hwnd = hw(h);
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            continue; // 槽位保留：不摆 iconic/zoomed/不可见窗口
        }
        let r = rects[i];
        // 帧校准：Win11 可见帧内缩于窗口矩形（不可见调整边框 ~7px），矩形相贴时
        // 可见内容之间仍有大缝。把窗口矩形按实际内缩放大，让可见边缘对齐槽位。
        let (dl, dt, dr, db) = frame_insets(h);
        // 残差补偿：实测 DWM 扩展帧边界比真实可见帧每边大约多 2px（本机/WT），
        // 向外再补 2px，把可见间隙压到 ~0（目标 0~2px）
        const EDGE_COMP: i32 = 2;
        let tx = r.x - dl - EDGE_COMP;
        let ty = r.y - dt - EDGE_COMP;
        let tw = r.w + dl + dr + 2 * EDGE_COMP;
        let th = r.h + dt + db + 2 * EDGE_COMP;
        let cur = window_rect(h);
        if cur.left == tx
            && cur.top == ty
            && (cur.right - cur.left) == tw
            && (cur.bottom - cur.top) == th
        {
            continue; // 实际已在位
        }
        if lmb_down || st.drag_preview == Some(h) {
            if st.drag_preview == Some(h) {
                tlog!("[dbg] normalize yield {h:#X} (drag_preview)");
            }
            continue; // 用户正在拖该窗（MOVESIZESTART..END 区间或 LMB 按住）：让位摆位
        }
        if let Err(e) = SetWindowPos(
            hwnd,
            None,
            tx,
            ty,
            tw,
            th,
            SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOACTIVATE,
        ) {
            tlog!("[twm] SetWindowPos {h:#X} failed: {e}");
        }
    }
}

fn normalize_all(st: &mut State) {
    for mi in 0..st.monitors.len() {
        // normalize 需要 unsafe（Win32 调用），循环体单独包裹
        unsafe { normalize(st, mi) };
    }
}

// ---------------------------------------------------------------- 事件处理

unsafe fn manage(st: &mut State, h: H, dirty: &mut Vec<usize>) {
    // Win+/ 意图屏：3 秒内入局的新窗强制归意图屏（其余按中心判屏）
    let mi = match st.intent.take() {
        Some((imi, t)) if t.elapsed() < std::time::Duration::from_secs(3) => imi,
        _ => monitor_index_of(st, h),
    };
    st.monitors[mi].order.push(h);
    st.managed.insert(h, mi);
    dirty.push(mi);
    let zoomed = IsZoomed(hw(h)).as_bool();
    if zoomed {
        // 创建即最大化（ELY 前科）：自动还原收进布局
        let _ = ShowWindow(hw(h), SW_RESTORE);
    }
    tlog!(
        "[twm] manage {h:#X} '{}' (monitor #{mi}{})",
        win_title(h),
        if zoomed { ", was-maximized->restore" } else { "" }
    );
}

unsafe fn unmanage(st: &mut State, h: H, dirty: &mut Vec<usize>) {
    if let Some(mi) = st.managed.remove(&h) {
        st.monitors[mi].order.retain(|x| *x != h);
        dirty.push(mi);
        tlog!("[twm] unmanage {h:#X} '{}'（回缩重排）", win_title(h));
    }
}

unsafe fn handle_drag_end(st: &mut State, h: H, mi: usize, dirty: &mut Vec<usize>) {
    // 落点 = 拖动期间记录的矩形（竞态免疫）；缺失时退回落点活矩形
    let (l, t, w, hh) = match st.drag_rect.take() {
        Some((dh, r)) if dh == h => r,
        _ => {
            let r = window_rect(h);
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        }
    };
    let c = POINT {
        x: l + w / 2,
        y: t + hh / 2,
    };
    let mi_now = monitor_index_of_point(st, c);
    if mi_now != mi {
        // 跨屏拖动：用户主动离场——移出旧屏排名，落点保持浮动
        tlog!("[twm] drag off-monitor: {h:#X} released（留在落点浮动）");
        unmanage(st, h, dirty);
        return;
    }
    let n = st.monitors[mi].order.len();
    let rects = layout::to_pixels(&layout::slots(n), &st.monitors[mi].wa);
    let mut best: Option<(usize, i64)> = None;
    for (i, r) in rects.iter().enumerate() {
        let rx = r.x + r.w / 2;
        let ry = r.y + r.h / 2;
        let dx = (c.x - rx) as i64;
        let dy = (c.y - ry) as i64;
        let d = dx * dx + dy * dy;
        if best.map_or(true, |(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    if let Some((target, _)) = best {
        if let Some(cur) = st.monitors[mi].order.iter().position(|x| *x == h) {
            if target != cur {
                layout::move_to_rank(&mut st.monitors[mi].order, cur, target);
                tlog!("[twm] drag rank {cur} -> {target}");
            }
        }
    }
    dirty.push(mi); // 不论排名是否变化都 normalize（把拖偏的吸附回槽位）
}

unsafe fn handle_event(st: &mut State, ev: u32, h: H, dirty: &mut Vec<usize>) {
    match ev {
        EVENT_OBJECT_SHOW => {
            if !st.managed.contains_key(&h) {
                if is_whitelist_top_level(h) {
                    manage(st, h, dirty);
                }
            } else {
                if let Some(&mi) = st.managed.get(&h) {
                    dirty.push(mi);
                }
            }
        }
        EVENT_OBJECT_DESTROY => {
            if st.drag_preview == Some(h) {
                st.drag_preview = None;
            }
            unmanage(st, h, dirty);
        }
        EVENT_OBJECT_LOCATIONCHANGE => {
            if let Some(&mi) = st.managed.get(&h) {
                dirty.push(mi);
            }
            // LMB 按住 = 用户正在拖：实时记录落点矩形（handle_drag_end 信任
            // 该记录而非活矩形，消除"MOVESIZEEND 前已被吸回原槽"的竞态）。
            // 用自跟踪 LMB 状态而非 GetAsyncKeyState（PowerToys 下不可靠）。
            if LMB_DOWN.load(Ordering::Acquire) {
                let r = window_rect(h);
                st.drag_rect = Some((
                    h,
                    (
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                    ),
                ));
                // 外部拖拽兼容：PowerToys Move / 其他工具移窗不走 WinEvent
                // MOVESIZE，只有 LOCATIONCHANGE 流——LMB 按住 + 被管窗移动
                // = 有人（或某工具）在拖它 → 进预览模式 + normalize 让位
                if st.drag_preview != Some(h) {
                    tlog!("[dbg] external drag start {h:#X}");
                    st.drag_preview = Some(h);
                }
            }
        }
        EVENT_SYSTEM_MOVESIZESTART => {
            // 被管窗开始拖/缩 → 进预览模式（overlay 切高亮落点分区）
            tlog!("[dbg] ev MOVESIZESTART {h:#X} managed={}", st.managed.contains_key(&h));
            if st.managed.contains_key(&h) {
                st.drag_preview = Some(h);
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            tlog!("[dbg] ev MOVESIZEEND {h:#X}");
            st.drag_preview = None; // 先退预览，再判落点
            if let Some(&mi) = st.managed.get(&h) {
                handle_drag_end(st, h, mi, dirty);
            } else {
                // 非白名单窗口的拖动也会释放 LMB 抑制：全刷一遍（幂等，便宜）
                for i in 0..st.monitors.len() {
                    dirty.push(i);
                }
            }
        }
        EVENT_SYSTEM_FOREGROUND => {
            let managed_now = st.managed.contains_key(&h);
            st.focus_managed = managed_now;
            if managed_now {
                st.last_focus = Some(h);
            }
            tlog!("[twm] fg {h:#X} managed={managed_now}");
        }
        _ => {}
    }
}

fn drain() {
    let events: Vec<(u32, H)> = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *q)
    };
    PENDING.store(false, Ordering::Release);
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.as_mut() else { return };
    let mut dirty: Vec<usize> = Vec::new();
    for (ev, h) in events {
        unsafe { handle_event(st, ev, h, &mut dirty) };
    }
    dirty.sort_unstable();
    dirty.dedup();
    for mi in dirty {
        unsafe { normalize(st, mi) };
    }
    // 焦点绿框 / 拖动预览：overlay 统一在 drain 末尾更新；1s 定时器兜底漂移
    if let Some(p) = st.drag_preview {
        // 预览模式：高亮"拖到哪、放手后落哪个分区"（与 handle_drag_end 同一
        // 最近分区算法，所见即所得）；跨屏拖 = 离场浮动，不高亮
        let mut done = false;
        if let Some(&mi) = st.managed.get(&p) {
            let n = st.monitors[mi].order.len();
            if n > 0 {
                let rects = layout::to_pixels(&layout::slots(n), &st.monitors[mi].wa);
                let c = unsafe { window_center(p) };
                if unsafe { monitor_index_of_point(st, c) } == mi {
                    let mut best: Option<(usize, i64)> = None;
                    for (i, r) in rects.iter().enumerate() {
                        let dx = (c.x - (r.x + r.w / 2)) as i64;
                        let dy = (c.y - (r.y + r.h / 2)) as i64;
                        let d = dx * dx + dy * dy;
                        if best.map_or(true, |(_, bd)| d < bd) {
                            best = Some((i, d));
                        }
                    }
                    if let Some((t, _)) = best {
                        let r = rects[t];
                        unsafe { set_overlay(1, r.x, r.y, r.w, r.h) };
                        done = true;
                    }
                }
            }
        }
        if !done {
            unsafe { hide_overlay() };
        }
    } else if st.focus_managed {
        if let Some(p) = st.last_focus {
            if st.managed.contains_key(&p) {
                unsafe { show_focus_overlay(p) };
            }
        }
    } else {
        unsafe { hide_overlay() };
    }
}

// ---------------------------------------------------------------- 屏幕管理

unsafe fn build_monitors(st: &mut State) {
    MON_LIST.with(|m| m.borrow_mut().clear());
    let _ = EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM(0));
    let list = MON_LIST.with(|m| m.borrow().clone());
    if list.is_empty() {
        return;
    }
    // 保留旧排名序，按窗口中心重assign到新屏
    let old: Vec<MonitorState> = std::mem::take(&mut st.monitors);
    st.monitors = list
        .into_iter()
        .map(|(mrect, wa)| MonitorState {
            mrect,
            wa,
            order: Vec::new(),
        })
        .collect();
    st.managed.clear();
    for om in &old {
        for &h in &om.order {
            if IsWindow(Some(hw(h))).as_bool() {
                let mi = monitor_index_of(st, h);
                st.monitors[mi].order.push(h);
                st.managed.insert(h, mi);
            }
        }
    }
    normalize_all(st);
}

// ---------------------------------------------------------------- 焦点移动

// ---------------------------------------------------------------- 焦点绿框 overlay
//
// 弃用 DWMWA_BORDER_COLOR 的原因（2026-12-31 实测）：① WT 在激活/重渲染时擦除
// 边框色，且焦点未变时无事件可依赖 → 绿框"消失又再现"；② 边框画在可见帧边缘，
// 屏幕边缘侧会被显示器切掉。自绘 overlay 是我们自己的窗口：擦不掉、坐标自控。
// 形态：分层透明窗口 + LWA_COLORKEY 抠底，WM_PAINT 画 2px 绿环贴焦点窗可见帧。
// 同一基础设施下一轮复用做拖动目标预览。

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_OV_RECT: Mutex<Option<[i32; 4]>> = Mutex::new(None);
// 0 = 焦点绿环（不透明）；1 = 拖动预览（落点分区半透明高亮）
static OV_MODE: AtomicIsize = AtomicIsize::new(0);

unsafe fn create_overlay() -> Option<HWND> {
    let class_name: Vec<u16> = "twm_overlay\0".encode_utf16().collect();
    let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).ok()?.0);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
            | WS_EX_TOPMOST,
        PCWSTR(class_name.as_ptr()),
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None, // hwndparent
        None, // hmenu
        Some(hinst),
        None, // lpparam
    )
    .ok()?;
    // 纯黑 = 全透明（colorkey 抠底）
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0x000000), 0, LWA_COLORKEY);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    Some(hwnd)
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let _ = GetClientRect(hwnd, &mut rc);
    let green = CreateSolidBrush(COLORREF(0x0076E600)); // #00e676
    if OV_MODE.load(Ordering::Acquire) == 1 {
        // 拖动预览：落点分区整块高亮（透明度由 overlay 层 alpha=90 控制）
        let _ = FillRect(hdc, &rc, green);
    } else {
        // 焦点环：绿底 + 2px 内缩黑心（黑 = colorkey 全透明）
        let black = CreateSolidBrush(COLORREF(0x000000));
        let _ = FillRect(hdc, &rc, green);
        let inner = RECT {
            left: rc.left + 2,
            top: rc.top + 2,
            right: rc.right.saturating_sub(2),
            bottom: rc.bottom.saturating_sub(2),
        };
        let _ = FillRect(hdc, &inner, black);
        let _ = DeleteObject(black.into());
    }
    let _ = DeleteObject(green.into());
    let _ = EndPaint(hwnd, &ps);
}

/// overlay 统一摆位：mode 0=焦点绿环（alpha 255）/ 1=拖动预览（alpha 90）。
/// 幂等：mode 与矩形都没变就跳过（防事件风暴 + 防无谓重绘）；
/// mode 切换时重设分层 alpha 并强制重绘。
unsafe fn set_overlay(mode: i32, x: i32, y: i32, w: i32, h: i32) {
    let ov = OVERLAY_HWND.load(Ordering::Acquire);
    if ov == 0 {
        return;
    }
    let cur_mode = OV_MODE.load(Ordering::Acquire) as i32;
    let key = [x, y, w, h];
    {
        let mut last = LAST_OV_RECT.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref() == Some(&key) && cur_mode == mode {
            return;
        }
        *last = Some(key);
    }
    if cur_mode != mode {
        let alpha = if mode == 0 { 255u8 } else { 90u8 };
        let _ = SetLayeredWindowAttributes(
            hw(ov),
            COLORREF(0x000000),
            alpha,
            LWA_COLORKEY | LWA_ALPHA,
        );
        OV_MODE.store(mode as isize, Ordering::Release);
        let _ = InvalidateRect(Some(hw(ov)), None, true);
        let _ = UpdateWindow(hw(ov)); // 立即重绘，不等泵下一轮
    }
    tlog!("[twm] overlay show mode={mode} ({x},{y},{w},{h})");
    let _ = SetWindowPos(
        hw(ov),
        None,
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

/// 把 overlay 贴到 h 的可见帧（DWM 扩展帧边界）上
unsafe fn show_focus_overlay(h: H) {
    if let Some(e) = ext_bounds(h) {
        // 残差：DWM 扩展帧边界比真实可见帧每边大约 2px（与 EDGE_COMP 同源）。
        // 不内缩的话，屏幕边缘侧的绿环会漏到邻屏/任务栏上（2026-12-31 用户实测）。
        const OI: i32 = 2;
        let w = (e.right - e.left - 2 * OI).max(OI);
        let hh = (e.bottom - e.top - 2 * OI).max(OI);
        set_overlay(0, e.left + OI, e.top + OI, w, hh);
    }
}

unsafe fn hide_overlay() {
    let ov = OVERLAY_HWND.load(Ordering::Acquire);
    if ov != 0 {
        let _ = ShowWindow(hw(ov), SW_HIDE);
    }
    // 清幂等缓存：焦点回来时即使矩形相同也要重新 SHOW
    let mut last = LAST_OV_RECT.lock().unwrap_or_else(|e| e.into_inner());
    *last = None;
}

// ---------------------------------------------------------------- 托盘图标
//
// v1.3：双击 exe 后台运行（windows subsystem，无控制台）+ 通知区常驻。
// 图标程序化绘制（32x32 绿环，AND mask 抠透明），零资源文件、零构建依赖。
// 右键菜单：打开日志 / 退出。

static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);

fn widen(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn make_tray_icon() -> HICON {
    // 32x32：XOR 位图（32bpp 颜色）+ AND mask（1=透明）。环对称，
    // 位图上下序陷阱（bottom-up）对图案无影响。
    let w = 32i32;
    let mut xor = vec![0u8; (w * w * 4) as usize];
    let mut and = vec![0u8; (((w * w) + 31) / 32 * 4) as usize];
    for y in 0..w {
        for x in 0..w {
            let ring = x < 3 || x >= w - 3 || y < 3 || y >= w - 3;
            let i = (y * w + x) as usize;
            if ring {
                let o = i * 4;
                xor[o] = 0x76; // B
                xor[o + 1] = 0xE6; // G
                xor[o + 2] = 0x00; // R
                xor[o + 3] = 0xFF;
            } else {
                and[i / 8] |= 1u8 << (7 - (i % 8) as u32); // 透明
            }
        }
    }
    let hbmp_color = CreateBitmap(w, w, 1, 32, Some(xor.as_mut_ptr() as *mut _));
    let hbmp_mask = CreateBitmap(w, w, 1, 1, Some(and.as_mut_ptr() as *mut _));
    if hbmp_color.is_invalid() || hbmp_mask.is_invalid() {
        tlog!("[twm] tray icon: CreateBitmap failed");
        return HICON::default();
    }
    let ii = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbmp_mask,
        hbmColor: hbmp_color,
    };
    let icon = CreateIconIndirect(&ii).unwrap_or_default();
    let _ = DeleteObject(hbmp_mask.into());
    let _ = DeleteObject(hbmp_color.into());
    icon
}

unsafe fn add_tray_icon(mhwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: mhwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: make_tray_icon(),
        ..Default::default()
    };
    let tip = widen("tiling-wm");
    for (i, &c) in tip.iter().enumerate().take(nid.szTip.len()) {
        nid.szTip[i] = c;
    }
    if Shell_NotifyIconW(NIM_ADD, &mut nid).as_bool() {
        TRAY_ICON.store(nid.hIcon.0 as isize, Ordering::Release);
        tlog!("[twm] tray icon added");
    } else {
        tlog!("[twm] tray icon add FAILED");
    }
}

unsafe fn remove_tray_icon() {
    if TRAY_ICON.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hw(MAIN_HWND.load(Ordering::Acquire)),
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
    let h = TRAY_ICON.swap(0, Ordering::AcqRel);
    if h != 0 {
        let _ = DestroyIcon(HICON(h as *mut _));
    }
    tlog!("[twm] tray icon removed");
}

unsafe fn show_tray_menu(hwnd: HWND, x: i32, y: i32) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let t_log = widen("打开日志");
    let t_exit = widen("退出");
    let _ = AppendMenuW(menu, MF_STRING, MENU_LOG as usize, PCWSTR(t_log.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, PCWSTR(t_exit.as_ptr()));
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, x, y, None, hwnd, None);
    let _ = DestroyMenu(menu);
}

unsafe fn set_foreground(target: H) {
    let fg = GetForegroundWindow();
    let mut pid = 0u32;
    let fg_tid = GetWindowThreadProcessId(fg, Some(&mut pid));
    let our_tid = GetCurrentThreadId();
    if pid != 0 {
        let _ = AllowSetForegroundWindow(pid);
    }
    let attached = fg_tid != our_tid && AttachThreadInput(our_tid, fg_tid, true).as_bool();
    let _ = SetForegroundWindow(hw(target));
    if attached {
        let _ = AttachThreadInput(our_tid, fg_tid, false);
    }
}

unsafe fn move_focus(st: &mut State, dir: (i32, i32)) {
    if st.monitors.is_empty() {
        return;
    }
    let fg_h = GetForegroundWindow().0 as isize;
    let mi = st
        .last_focus
        .and_then(|h| st.managed.get(&h).copied())
        .or_else(|| st.managed.get(&fg_h).copied())
        .unwrap_or(0)
        .min(st.monitors.len() - 1);
    let order = st.monitors[mi].order.clone();
    if order.is_empty() {
        return;
    }
    let visible = |h: &H| IsWindowVisible(hw(*h)).as_bool() && !IsIconic(hw(*h)).as_bool();
    let origin = order
        .iter()
        .copied()
        .find(|h| Some(*h) == st.last_focus && visible(&h))
        .or_else(|| order.iter().copied().find(|h| visible(h)))
        .unwrap_or(order[0]);
    let oc = window_center(origin);
    let (dirx, diry) = dir;
    let mut best: Option<(H, i64)> = None;
    for &h in &order {
        if h == origin || !visible(&h) {
            continue;
        }
        let c = window_center(h);
        let dx = c.x - oc.x;
        let dy = c.y - oc.y;
        let pri = dx * dirx + dy * diry;
        if pri <= 0 {
            continue;
        }
        let perp = if diry == 0 { dy.abs() } else { dx.abs() };
        let score = pri as i64 + 2 * perp as i64;
        if best.map_or(true, |(_, b)| score < b) {
            best = Some((h, score));
        }
    }
    if let Some((target, _)) = best {
        set_foreground(target);
        tlog!("[twm] focus -> {target:#X} '{}'", win_title(target));
    }
}

// ---------------------------------------------------------------- Alt+drag（PowerToys 兼容）
//
// PowerToys "Move" 习惯：Alt + 按住窗口任意位置拖动。WH_MOUSE_LL 自接管：
// Alt+LBUTTONDOWN 落在被管窗 → 吞掉事件（WT 收不到点击：无文本选择、
// 无标题栏拖拽争抢），按光标 delta 自摆窗口；松手把 MOVESIZEEND 注入
// 自家事件队列——预览/让位摆位/落点判定/重排全部复用现有管线，
// 零第二套实现。钩子回调只锁短Mutex+异步 SetWindowPos，不做重活。

static ALTDRAG: Mutex<Option<(H, i32, i32, i32, i32)>> = Mutex::new(None);
// (hwnd, 按下时光标 x/y, 按下时窗口 x/y)；移动用绝对式
// newpos = win0 + (cur - grab)，逐事件自校正。增量累加会被首事件坐标
// 空间误差放大成总偏移（2026-12-31 实测首步 -2396 vs 真实 -153，窗飞邻屏）

// Alt 键自跟踪状态：不信任 GetAsyncKeyState（PowerToys 开着 Move 时用户
// 真机 Alt+drag 实测到左键按下时 GetAsyncKeyState(Alt)=false，而注入的
// Alt 为 true——异步键状态链在 PowerToys 键盘钩子介入下不可靠）。
// 自有 WH_KEYBOARD_LL 钩子晚于 PowerToys 安装 → 链上先被调用 → 即使
// PowerToys 之后吞掉 Alt 事件，我们也已记录到原始按下/抬起。
static ALT_DOWN: AtomicBool = AtomicBool::new(false);

// 左键状态自跟踪（鼠标 LL 事件可达，不信任 GetAsyncKeyState——PowerToys
// 环境下异步键状态链不可靠，实测 Alt/LBUTTON 读 false）。用途：识别"外部
// 拖拽进行中"（PowerToys Move / 原生标题栏拖：它们不走 WinEvent MOVESIZE，
// 只有 LOCATIONCHANGE 流）→ 预览 + 让位摆位；左键抬起 → 落点管线。
static LMB_DOWN: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn kb_ll_cb(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code != 0 {
        return CallNextHookEx(None, code, wp, lp);
    }
    let msg = (wp.0 as u32) & 0xFFFF;
    let kbd = *(lp.0 as *mut KBDLLHOOKSTRUCT);
    if kbd.vkCode == VK_MENU_RAW as u32 {
        let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
        let prev = ALT_DOWN.swap(down, Ordering::AcqRel);
        if prev != down {
            tlog!("[dbg] alt key {down}");
        }
        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => ALT_DOWN.store(true, Ordering::Release),
            WM_KEYUP | WM_SYSKEYUP => ALT_DOWN.store(false, Ordering::Release),
            _ => {}
        }
        // Alt 键事件放行（不吞：其他应用/系统仍需看到 Alt）
        return CallNextHookEx(None, code, wp, lp);
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn install_kb_hook() {
    let Ok(hm) = GetModuleHandleW(PCWSTR::null()) else { return };
    match SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_ll_cb), Some(HINSTANCE(hm.0)), 0) {
        Ok(_) => tlog!("[twm] keyboard ll hook installed (Alt tracking)"),
        Err(e) => tlog!("[twm] keyboard ll hook FAILED: {e}"),
    }
}

unsafe fn top_level_under(x: i32, y: i32) -> H {
    let w = WindowFromPoint(POINT { x, y });
    if w.0.is_null() {
        return 0;
    }
    GetAncestor(w, GA_ROOT).0 as isize
}

unsafe fn is_managed_h(h: H) -> bool {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.as_ref().map_or(false, |s| s.managed.contains_key(&h))
}

unsafe extern "system" fn mouse_ll_cb(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // nCode = HC_ACTION(0) 才是真实事件；负码/其他码放行
    if code != 0 {
        return CallNextHookEx(None, code, wp, lp);
    }
    let msg = (wp.0 as u32) & 0xFFFF;
    let mut g = ALTDRAG.lock().unwrap_or_else(|e| e.into_inner());
    match msg {
        WM_LBUTTONDOWN => {
            LMB_DOWN.store(true, Ordering::Release);
            let mut cur = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cur);
            let alt = ALT_DOWN.load(Ordering::Acquire);
            let h = top_level_under(cur.x, cur.y);
            let managed = h != 0 && is_managed_h(h);
            // 决定性诊断：每个到达本钩子的左键按下都记一行——若用户
            // Alt+drag 时此行不出现 = 事件被更前置的钩子（PowerToys Move?）
            // 截走，twm 侧任何改动都无效
            tlog!(
                "[dbg] ll down cur=({},{}) alt={alt} h={h:#X} managed={managed}",
                cur.x,
                cur.y
            );
            if alt && managed {
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                let _ = GetWindowRect(hw(h), &mut r);
                *g = Some((h, cur.x, cur.y, r.left, r.top));
                tlog!(
                    "[dbg] altdrag down {h:#X} win=({},{}) cur=({},{})",
                    r.left,
                    r.top,
                    cur.x,
                    cur.y
                );
                enqueue_event(EVENT_SYSTEM_MOVESIZESTART, h); // 进预览模式
                return LRESULT(1); // 吞掉：这次点击不给 WT
            }
        }
        WM_MOUSEMOVE => {
            if let Some((h, gx0, gy0, wx0, wy0)) = g.as_mut() {
                // 绝对定位（不增量累加）：newpos = 起点 + (当前光标 - 按下光标)。
                // 增量累加会被首事件坐标空间误差放大成总偏移（实测首步 -2396 vs
                // 真实 -153，窗飞邻屏）；绝对式逐事件自校正，丢帧/合并免疫。
                let mut cur = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cur);
                let nx = *wx0 + (cur.x - *gx0);
                let ny = *wy0 + (cur.y - *gy0);
                tlog!("[dbg] altdrag move {h:#X} cur=({},{}) -> ({},{})", cur.x, cur.y, nx, ny);
                let _ = SetWindowPos(
                    hw(*h),
                    None,
                    nx,
                    ny,
                    0,
                    0,
                    SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
                );
                // 移动事件不吞：LL 钩子 return 1 会连系统光标移动一起抑制
                // （2026-12-31 实测：吞 move → GetCursorPos 全程不变 → 光标冻住、
                // 窗口不跟手）。down/up 才吞（防 WT 点击/选择争抢）
                return CallNextHookEx(None, code, wp, lp);
            }
        }
        WM_LBUTTONUP => {
            LMB_DOWN.store(false, Ordering::Release);
            if let Some((h, _, _, _, _)) = g.take() {
                tlog!("[dbg] altdrag up {h:#X}");
                enqueue_event(EVENT_SYSTEM_MOVESIZEEND, h); // 落点判定走现有管线
                return LRESULT(1);
            }
            // 外部拖拽（PowerToys/原生）的放手：drag_preview 有目标 → 注入
            // MOVESIZEEND 走落点管线（重排+吸附）。重复注入无害：第二次
            // 最近分区=当前排名，no-op。
            let dp = {
                let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.as_ref().and_then(|s| s.drag_preview)
            };
            if let Some(p) = dp {
                tlog!("[dbg] external drag up {p:#X} -> drop");
                enqueue_event(EVENT_SYSTEM_MOVESIZEEND, p);
            }
        }
        _ => {}
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn install_mouse_hook() {
    let Ok(hm) = GetModuleHandleW(PCWSTR::null()) else {
        tlog!("[twm] mouse ll hook FAILED: no module handle");
        return;
    };
    match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_cb), Some(HINSTANCE(hm.0)), 0) {
        Ok(_hh) => {
            tlog!("[twm] mouse ll hook installed (Alt+drag)");
        }
        Err(e) => tlog!("[twm] mouse ll hook FAILED: {e}"),
    }
}

// ---------------------------------------------------------------- 热键 / 新终端

unsafe fn spawn_wt() {
    match Command::new("wt.exe").spawn() {
        Ok(_) => tlog!("[twm] Win+/ -> wt.exe spawned"),
        Err(e) => tlog!("[twm] spawn wt.exe failed: {e}"),
    }
}

unsafe fn install_hotkeys(mhwnd: HWND) {
    let regs = [
        (HK_LEFT, MOD_ALT | MOD_NOREPEAT, VK_LEFT),
        (HK_RIGHT, MOD_ALT | MOD_NOREPEAT, VK_RIGHT),
        (HK_UP, MOD_ALT | MOD_NOREPEAT, VK_UP),
        (HK_DOWN, MOD_ALT | MOD_NOREPEAT, VK_DOWN),
        (HK_WIN_SLASH, MOD_WIN | MOD_NOREPEAT, VK_OEM_2),
        (HK_QUIT, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, VK_Q),
    ];
    for (id, mods, vk) in regs {
        let ok = RegisterHotKey(Some(mhwnd), id, mods, vk.0 as u32).is_ok();
        tlog!("[twm] hotkey id={id} mods={mods:?} vk={vk:?} -> {}", if ok { "OK" } else { "FAILED" });
    }
}

unsafe fn install_hooks() {
    let events = [
        EVENT_OBJECT_SHOW,
        EVENT_OBJECT_DESTROY,
        EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_SYSTEM_MOVESIZESTART,
        EVENT_SYSTEM_MOVESIZEEND,
        EVENT_SYSTEM_FOREGROUND,
    ];
    for ev in events {
        // 0 = WINEVENT_OUTOFCONTEXT（0.101 未导出该常量，用字面值）
        let _hook = SetWinEventHook(ev, ev, None, Some(win_event_cb), 0, 0, 0);
        tlog!("[twm] hook {ev:#x} installed");
    }
}

// ---------------------------------------------------------------- 消息窗 / 主循环

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // panic 不得穿越 FFI 边界（同上）
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(v) => v,
        Err(_) => {
            tlog!("[twm] PANIC in wnd_proc (msg={msg:#x}) — swallowed, WM survives");
            LRESULT(0)
        }
    }
}

unsafe extern "system" fn wnd_proc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_TICK => {
            drain();
            LRESULT(0)
        }
        WM_TIMER if wp.0 as i32 == 1 => {
            // overlay 位置兜底刷新（防漂移）；预览模式优先，定时器不抢
            with_state(|st| {
                if st.drag_preview.is_some() {
                    return;
                }
                if st.focus_managed {
                    if let Some(p) = st.last_focus {
                        if st.managed.contains_key(&p) {
                            unsafe { show_focus_overlay(p) };
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_PAINT if hwnd.0 as isize == OVERLAY_HWND.load(Ordering::Acquire) => {
            unsafe { paint_overlay(hwnd) };
            LRESULT(0)
        }
        WM_TRAY => {
            // lParam = 鼠标消息；右键弹菜单
            let m = (lp.0 & 0xFFFF) as u32;
            if m == WM_RBUTTONUP || m == WM_CONTEXTMENU {
                let x = (lp.0 & 0xFFFF) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                unsafe { show_tray_menu(hwnd, x, y) };
            }
            LRESULT(0)
        }
        WM_COMMAND if (wp.0 as u32 & 0xFFFF0000) == 0 => {
            // 托盘菜单命令（低字 = id）
            match wp.0 as u32 & 0xFFFF {
                MENU_EXIT => PostQuitMessage(0),
                MENU_LOG => {
                    let _ = Command::new("notepad").arg(log_path()).spawn();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wp.0 as i32 {
                HK_QUIT => PostQuitMessage(0),
                HK_WIN_SLASH => {
                    // 意图屏：前台是被管窗 → 其所在屏；焦点在非被管窗/桌面 →
                    // 鼠标光标所在屏（点目标屏再 Win+/ 即开在目标屏，2026-12-31
                    // 用户诉求：旧规则取前台窗中心，点副屏桌面时前台=Progman，
                    // 中心落主屏 → 永远开主屏）；兜底最后聚焦的被管窗所在屏
                    let (mi, src) = {
                        let mut g = STATE.lock().unwrap();
                        let st = g.as_mut().unwrap();
                        let fg_h = GetForegroundWindow().0 as isize;
                        let (m, src) = match st.managed.get(&fg_h).copied() {
                            Some(mi) => (mi, "focus-managed"),
                            None => {
                                let mut pt = POINT { x: 0, y: 0 };
                                if GetCursorPos(&mut pt).is_ok() {
                                    (monitor_index_of_point(st, pt), "cursor")
                                } else {
                                    (
                                        st.last_focus
                                            .and_then(|h| st.managed.get(&h).copied())
                                            .unwrap_or(0),
                                        "last-focus",
                                    )
                                }
                            }
                        };
                        st.intent = Some((m, std::time::Instant::now()));
                        (m, src)
                    };
                    tlog!("[twm] Win+/ -> intent monitor #{mi} ({src})");
                    spawn_wt();
                }
                id => {
                    let dir = match id {
                        HK_LEFT => (-1i32, 0),
                        HK_RIGHT => (1, 0),
                        HK_UP => (0, -1),
                        HK_DOWN => (0, 1),
                        _ => (0, 0),
                    };
                    if dir != (0, 0) {
                        with_state(|st| move_focus(st, dir));
                    }
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            with_state(|st| build_monitors(st));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn create_msg_window() -> Option<HWND> {
    let class_name: Vec<u16> = "twm_msg_window\0".encode_utf16().collect();
    let hm = GetModuleHandleW(PCWSTR::null()).ok()?;
    let hinst = HINSTANCE(hm.0);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: HICON::default(),
        hCursor: HCURSOR::default(),
        hbrBackground: HBRUSH::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hIconSm: HICON::default(),
    };
    RegisterClassExW(&wc);
    CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(class_name.as_ptr()),
        PCWSTR::null(),
        WINDOW_STYLE(0),
        0,
        0,
        0,
        0,
        None, // hwndparent
        None, // hmenu
        Some(hinst),
        None, // lpparam
    )
    .ok()
}

fn main() {
    tlog!("[twm] starting...");
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // 单实例：TCP 端口守卫（绑定成功 = 首个实例；守卫随进程存活）
    let _instance_guard = match TcpListener::bind("127.0.0.1:47654") {
        Ok(l) => l,
        Err(_) => {
            tlog!("[twm] already running; exit");
            return;
        }
    };

    let Some(mhwnd) = (unsafe { create_msg_window() }) else {
        tlog!("[twm] FATAL: message window creation failed");
        return;
    };
    MAIN_HWND.store(mhwnd.0 as isize, Ordering::Release);
    unsafe { add_tray_icon(mhwnd) };

    unsafe {
        install_hooks();
        install_mouse_hook();
        install_kb_hook();
        install_hotkeys(mhwnd);

        // 状态初始化：屏幕列表 + 初始扫描（按空间序登记既有窗口）
        let mut g = STATE.lock().unwrap();
        let st = g.insert(State {
            monitors: Vec::new(),
            managed: HashMap::new(),
            last_focus: None,
            focus_managed: false,
            intent: None,
            drag_rect: None,
            drag_preview: None,
        });
        build_monitors(st);
        SCAN_LIST.with(|s| s.borrow_mut().clear());
        let _ = EnumWindows(Some(scan_cb), LPARAM(0));
        let mut found = SCAN_LIST.with(|s| s.borrow().clone());
        found.retain(|h| is_whitelist_top_level(*h));
        found.sort_by_key(|h| {
            let rc = window_rect(*h);
            (rc.top, rc.left)
        });
        let mut dirty: Vec<usize> = Vec::new();
        for h in found {
            let mi = monitor_index_of(st, h);
            st.monitors[mi].order.push(h);
            st.managed.insert(h, mi);
            dirty.push(mi);
        }
        dirty.sort_unstable();
        dirty.dedup();
        for mi in dirty {
            normalize(st, mi);
        }
        // v1.1：overlay 绿框（创建 + 1s 兜底定时器）
        if let Some(ov) = create_overlay() {
            OVERLAY_HWND.store(ov.0 as isize, Ordering::Release);
            let _ = SetTimer(Some(ov), 1, 1000, None);
            tlog!("[twm] overlay created {:#X}", ov.0 as isize);
        } else {
            tlog!("[twm] overlay creation FAILED");
        }
        // 当前前台的被管窗口立即上绿框（overlay 只靠 drain 更新的话，
        // 启动后若无事件会一直不显示——init 必须直接摆一次）
        let fg_h = GetForegroundWindow().0 as isize;
        if st.managed.contains_key(&fg_h) {
            st.last_focus = Some(fg_h);
            st.focus_managed = true;
            show_focus_overlay(fg_h);
        }
        tlog!(
            "[twm] init: {} monitor(s), {} managed window(s)",
            st.monitors.len(),
            st.managed.len()
        );
    }

    tlog!("[twm] ready. Win+/ 新终端 | Alt+方向 移焦 | 拖动重排 | Alt+Shift+Q 退出");

    unsafe {
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == 0 || r.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
    unsafe { remove_tray_icon() };
    tlog!("[twm] bye.");
}