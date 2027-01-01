//! ttwm — 轻量高性能 Windows 平铺窗口管理器（入口 / Win32 后端）。
//! 规格：AGENTS.md v2.1；布局语义全在 `ttwm::layout`（纯函数，17 单测钉死）。
//!
//! 架构：
//!   SetWinEventHook(SHOW/DESTROY/LOCATIONCHANGE/MOVESIZESTART/END/FOREGROUND)
//!     → 事件队列（全局 Mutex）+ PostMessage 唤醒消息窗
//!     → WM_APP_TICK 时 drain：更新状态（排名序/被管集）→ normalize 脏屏
//!   normalize：排名 → slots → to_pixels → 幂等跳过未变 → 异步 SetWindowPos
//!
//! v1.1 (2026-12-31)：聚焦窗绿框（DWMWA_BORDER_COLOR）；帧校准消隙（窗口矩形按
//! DWMWA_EXTENDED_FRAME_BOUNDS 内缩展开，可见间隙归零）；Win+/ 意图屏（3 秒内
//! 入局的新窗强制归意图屏，解决"开在哪块屏"）。
//!
//! v1 边界（规格见 AGENTS.md）：
//!   - 白名单配置驱动（~/.ttwm/config.toml，TOML，进程名 basename 主键、
//!     路径无关；v1.6）；首运行播种带注释默认模板；Win+/ 启动目标可配置
//!   - 热键：Win+/ 新终端、Alt+Shift+Q 退出；注册失败仅记日志（无 LL 兜底）。
//!     Alt+方向移焦热键 v1.5.5 删除：RegisterHotKey 全局生效会吞掉资源管理器等
//!     应用的 Alt+Up/Left/Right 快捷键（用户实测踩坑）；移焦=鼠标点击
//!   - 最小化/最大化 = 槽位保留（跳过摆位，还原自动回槽）；创建即最大化 = 自动还原入局
//!   - 跨屏拖动 = 用户主动离场（移出布局，落点浮动）
//!   - 单实例 = TCP 端口守卫（静默退出第二个实例）
//!   未做：真全屏（非最大化）特判
//!
//! v1.3 (2026-12-31)：无控制台后台运行（windows subsystem）+ 通知区常驻托盘
//! （右键菜单：打开日志/退出）+ 日志落盘（%LOCALAPPDATA%\ttwm\ttwm.log）+
//! 拖动目标预览（拖动中 overlay 半透明高亮落点分区）。
//!
//! v1.5 (2026-12-31，用户决定)：**不支持 Alt+drag / PowerToys 拖拽兼容**。
//!   技术结论：钩子链抢不过 PowerToys（其键盘钩子吞 Alt，实测到左键按下时
//!   GetAsyncKeyState(Alt)=false）；用户决定即使 PowerToys 后续移除也不做
//!   该手势；只支持标题栏拖动。v1.4 的 Alt+drag / 外部拖拽兼容代码已删除。

#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateSolidBrush, DeleteObject, EndPaint, EnumDisplayMonitors,
    FillRect, GetMonitorInfoW, HBRUSH, HDC, HMONITOR, InvalidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, PAINTSTRUCT, UpdateWindow,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, VK_OEM_2, VK_Q,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use ttwm::config;
use ttwm::layout::{self, WorkArea};

// ---------------------------------------------------------------- 日志
// v1.3：windows subsystem 无控制台 → 日志落盘（每会话截断重写；崩溃取证靠
// 当次日志 + PDB）。托盘"打开日志"直接取该文件。
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn log_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    base.join("ttwm").join("ttwm.log")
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
        // 单调时钟时间戳（启动以来毫秒）：取证必需（tick 间隔/事件时序全靠它，
        // 2027-01-01 教训：无时间戳的日志无法区分"静止 5 秒"与"tick 饿死"）
        let ms = unsafe { GetTickCount64() };
        let _ = writeln!(f, "[+{:>8}.{:03}s] {msg}", ms / 1000, ms % 1000);
        let _ = f.flush();
    }
}

macro_rules! tlog {
    ($($arg:tt)*) => { log_write(format!($($arg)*)) };
}

// 原始 FFI：仅这几函数，避开 windows-rs 的 feature/类型摩擦。
#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
    fn GetUserDefaultLangID() -> u16;
}

// ---------------------------------------------------------------- 版本戳 + UI 语言
// 版本戳（编译期注入）：CARGO_PKG_VERSION + build.rs 的 git 短哈希。
// tooltip/菜单头/启动日志三处呈现——用户上报问题即知版本与提交（2027-01-01）。
const TTWM_VERSION: &str = env!("CARGO_PKG_VERSION");
const TTWM_COMMIT: &str = env!("TTWM_COMMIT");

/// 简体中文判定：仅 zh-Hans（0x0804 国服 / 0x0C04 新加坡）→ 中文界面；
/// 其余一律英文（含 zh-Hant 繁体）。用户定（2027-01-01）：只支持
/// 英语/简体中文，界面跟随系统语言设置，不提供语言选择器。
fn langid_is_zh_hans(lang: u16) -> bool {
    matches!(lang, 0x0804 | 0x0C04)
}

/// 启动时检测一次系统语言（GetUserDefaultLangID → LANGID）后定格
static UI_ZH: AtomicBool = AtomicBool::new(false);

/// UI 字符串二选一（zh-Hans / 其余语言）
fn ui_str(zh: &'static str, en: &'static str) -> &'static str {
    if UI_ZH.load(Ordering::Relaxed) {
        zh
    } else {
        en
    }
}

// UI 字符串表（全部经单测钉死：错字/语言放反/漏翻 = 测试红）
fn t_log() -> &'static str {
    ui_str("打开日志", "Open log")
}
fn t_exit() -> &'static str {
    ui_str("退出", "Exit")
}
fn t_auto() -> &'static str {
    ui_str("开机自启", "Start at login")
}
fn t_tip() -> &'static str {
    ui_str("轻量平铺窗口管理器", "tiny tiling WM")
}

/// --ui-lang QA 参数解析：Some(true)=强制中文，Some(false)=强制英文，
/// None=无效/缺失（回落系统检测）
fn parse_ui_lang_override(value: Option<&str>) -> Option<bool> {
    match value {
        Some("zh") => Some(true),
        Some("en") => Some(false),
        _ => None,
    }
}

type H = isize; // 窗口句柄（裸值）

/// isize 裸句柄 -> windows-rs HWND（HWND 字段是 *mut c_void）
fn hw(h: H) -> HWND {
    HWND(h as *mut std::ffi::c_void)
}

/// v1 白名单：Windows Terminal 窗口类（wt.exe 只是启动器）。配置化是下一版。
/// v1.6：白名单配置驱动（~/.ttwm/config.toml）；进程名主键、路径无关。
/// v1.7：Mutex（托盘"收编焦点窗"热重载写配置）
static CONFIG: std::sync::Mutex<config::Config> = std::sync::Mutex::new(config::Config {
    new_terminal: String::new(),
    windows: Vec::new(),
});
fn cfg() -> std::sync::MutexGuard<'static, config::Config> {
    CONFIG.lock().unwrap_or_else(|e| e.into_inner())
}
const VK_LBUTTON_RAW: i32 = 0x01;

const WM_APP_TICK: u32 = 0x8001; // WM_APP + 1
const WM_TRAY: u32 = 0x8003; // 托盘回调（uCallbackMessage）
const TRAY_ID: u32 = 1;
const MENU_LOG: u32 = 101;
const MENU_EXIT: u32 = 100;
const MENU_AUTOSTART: u32 = 102;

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
    // 视觉拖拽修复（2027-01-01 用户实测根因）：WT 等 XAML 标题栏拖拽期间只
    // 移动视觉层——HWND 原地不动，GetWindowRect/LOCATIONCHANGE 全盲（实测：
    // 拖 7 秒 HWND 纹丝不动，松手一次性提交到光标位）。故预览不能读 HWND
    // 矩形：拖拽起手记录 (hwnd, 光标-窗口中心) 偏移，期间用"光标-偏移"推算
    // 视觉位置（= 松手提交位，精确一致）。普通拖拽应用窗口跟手 1:1，两式等价。
    drag_offset: Option<(H, i32, i32)>,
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
        tlog!("[ttwm] PANIC in win_event_cb (event={event:#x}) — swallowed, WM survives");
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

/// 入队 + 唤醒消息泵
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

/// 白名单 + 顶层判定（v1.6：配置驱动多 app；class/process 任一命中，
/// 进程名 basename 主键——路径无关、绕开 Electron/Zed 类名撞车）
/// v1.8.1：shell 类黑名单兜底——任务栏/桌面等系统窗进程同为 explorer.exe，
/// 裸 process 条目会误收编（用户配置实测险踩）；黑名单类永不入局。
const DENY_SHELL_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "DummyDWMListenerWindow",
    "EdgeUiInputTopWndClass",
];

unsafe fn is_whitelist_top_level(h: H) -> bool {
    if GetWindow(hw(h), GW_OWNER).map_or(false, |o| o.0 as isize != 0) {
        return false; // 有 owner = 非顶层
    }
    let class = class_of(h);
    if DENY_SHELL_CLASSES.contains(&class.as_str()) {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hw(h), Some(&mut pid));
    let process = process_basename(pid);
    cfg().matches(
        if class.is_empty() {
            None
        } else {
            Some(class.as_str())
        },
        process.as_deref(),
    )
}

/// 进程映像 basename（QueryFullProcessImageNameW；SHOW 事件稀疏，无需缓存）
unsafe fn process_basename(pid: u32) -> Option<String> {
    let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok =
        QueryFullProcessImageNameW(hproc, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok();
    let _ = CloseHandle(hproc);
    if !ok || len == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..len as usize]);
    s.rsplit(['\\', '/']).next().map(|x| x.to_string())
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
            tlog!("[ttwm] SetWindowPos {h:#X} failed: {e}");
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
    let mut pid = 0u32;
    GetWindowThreadProcessId(hw(h), Some(&mut pid));
    tlog!(
        "[ttwm] manage {h:#X} '{}' class={} process={} (monitor #{mi}{})",
        win_title(h),
        class_of(h),
        process_basename(pid).unwrap_or_default(),
        if zoomed { ", was-maximized->restore" } else { "" }
    );
}

unsafe fn unmanage(st: &mut State, h: H, dirty: &mut Vec<usize>) {
    if let Some(mi) = st.managed.remove(&h) {
        st.monitors[mi].order.retain(|x| *x != h);
        dirty.push(mi);
        tlog!("[ttwm] unmanage {h:#X} '{}'（回缩重排）", win_title(h));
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
        tlog!("[ttwm] drag off-monitor: {h:#X} released（留在落点浮动）");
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
                tlog!("[ttwm] drag rank {cur} -> {target}");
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
                st.drag_offset = None;
            }
            unmanage(st, h, dirty);
        }
        EVENT_OBJECT_LOCATIONCHANGE => {
            if let Some(&mi) = st.managed.get(&h) {
                dirty.push(mi);
            }
            // LMB 按住 = 用户正在拖：实时记录落点矩形（handle_drag_end 信任
            // 该记录而非活矩形，消除"MOVESIZEEND 前已被吸回原槽"的竞态）
            if (GetAsyncKeyState(VK_LBUTTON_RAW) as u16 & 0x8000) != 0 {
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
            }
        }
        EVENT_SYSTEM_MOVESIZESTART => {
            // 被管窗开始拖/缩 → 进预览模式（overlay 切高亮落点分区）
            if st.managed.contains_key(&h) {
                st.drag_preview = Some(h);
                // 视觉拖拽修复：起手记录 光标-窗口中心 偏移（此刻两者皆真实）
                let mut cp = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut cp);
                let wc = window_center(h);
                st.drag_offset = Some((h, cp.x - wc.x, cp.y - wc.y));
                // 预览跟踪定时器：视觉拖拽期间无 LOCATIONCHANGE 可依赖
                // （HWND 不动），50ms 主动重算（20Hz，drain 极廉价）
                SetTimer(Some(hw(MAIN_HWND.load(Ordering::Acquire))), 2, 50, None);
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            st.drag_preview = None; // 先退预览，再判落点
            st.drag_offset = None;
            let _ = KillTimer(Some(hw(MAIN_HWND.load(Ordering::Acquire))), 2);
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
            tlog!("[ttwm] fg {h:#X} managed={managed_now}");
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
                // 视觉拖拽修复：用"光标-起手偏移"推算窗口视觉位置（WT 拖拽
                // 期间 HWND 不动，读它必冻结；松手提交位 = 此推算位，精确一致）
                let c = unsafe {
                    match st.drag_offset {
                        Some((dh, ox, oy)) if dh == p => {
                            let mut cp = POINT { x: 0, y: 0 };
                            let _ = GetCursorPos(&mut cp);
                            POINT {
                                x: cp.x - ox,
                                y: cp.y - oy,
                            }
                        }
                        _ => window_center(p),
                    }
                };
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
        // 自愈：FOREGROUND 事件可能先于 SHOW/manage 到达（事件顺序竞态，
        // Win+/ 新终端实测：fg managed=false 在 manage 之前），focus_managed
        // 滞后且无后续 fg 事件纠正 → 前台被管窗没绿环。drain 尾直接核对
        // 当前前台（2026-12-31 用户报：新终端聚焦但 border 不绿）
        let fg = unsafe { GetForegroundWindow().0 as isize };
        if fg != 0 && st.managed.contains_key(&fg) {
            st.focus_managed = true;
            st.last_focus = Some(fg);
            unsafe { show_focus_overlay(fg) };
        } else {
            unsafe { hide_overlay() };
        }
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
    let class_name: Vec<u16> = "ttwm_overlay\0".encode_utf16().collect();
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
        // 拖动预览 = 落点跑马灯：10px 亮绿边框，内部 colorkey 黑（全透明）。
        // 不用整块填充：被拖窗矩形 ≥ 分区矩形（帧校准外扩 ~12px/边），填充
        // 全被窗盖住，只剩顶层绿洗=「窗口变绿」——2026-12-31 用户实测反馈
        // 「绿罩只在被拖窗上、落点区没绿罩」的根因。边框画在最上层，压窗边
        // 也可见，跨分区时跑马灯跳位 = 落点指示。
        let black = CreateSolidBrush(COLORREF(0x000000));
        let _ = FillRect(hdc, &rc, black);
        const T: i32 = 10;
        let bands = [
            RECT { left: rc.left, top: rc.top, right: rc.right, bottom: (rc.top + T).min(rc.bottom) },
            RECT { left: rc.left, top: (rc.bottom - T).max(rc.top), right: rc.right, bottom: rc.bottom },
            RECT { left: rc.left, top: rc.top, right: (rc.left + T).min(rc.right), bottom: rc.bottom },
            RECT { left: (rc.right - T).max(rc.left), top: rc.top, right: rc.right, bottom: rc.bottom },
        ];
        for r in bands {
            let _ = FillRect(hdc, &r, green);
        }
        let _ = DeleteObject(black.into());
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
        // mode1 跑马灯要醒目（用户要"看得见落点"）：alpha 230；mode0 焦点环 255
        let alpha = if mode == 0 { 255u8 } else { 230u8 };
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
    tlog!("[ttwm] overlay show mode={mode} ({x},{y},{w},{h})");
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
        tlog!("[ttwm] tray icon: CreateBitmap failed");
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
    let tip = widen(&format!(
        "ttwm v{TTWM_VERSION} ({TTWM_COMMIT}) · {}",
        t_tip()
    ));
    for (i, &c) in tip.iter().enumerate().take(nid.szTip.len()) {
        nid.szTip[i] = c;
    }
    if Shell_NotifyIconW(NIM_ADD, &mut nid).as_bool() {
        TRAY_ICON.store(nid.hIcon.0 as isize, Ordering::Release);
        tlog!("[ttwm] tray icon added");
    } else {
        tlog!("[ttwm] tray icon add FAILED");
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
    tlog!("[ttwm] tray icon removed");
}

unsafe fn show_tray_menu(hwnd: HWND, x: i32, y: i32) {
    let Ok(menu) = CreatePopupMenu() else { return };
    // 版本头（置灰不可点）：用户上报问题 → 菜单截图即定位版本+提交
    let t_ver = widen(&format!("ttwm v{TTWM_VERSION} ({TTWM_COMMIT})"));
    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(t_ver.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let t_log = widen(t_log());
    let t_exit = widen(t_exit());
    let t_auto = widen(t_auto());
    let _ = AppendMenuW(menu, MF_STRING, MENU_LOG as usize, PCWSTR(t_log.as_ptr()));
    let on = unsafe { autostart_is_on() };
    let auto_flags = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
    let _ = AppendMenuW(menu, auto_flags, MENU_AUTOSTART as usize, PCWSTR(t_auto.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, PCWSTR(t_exit.as_ptr()));
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, x, y, None, hwnd, None);
    let _ = DestroyMenu(menu);
}

// ---------------------------------------------------------------- 开机自启
// v1.5.4：托盘"开机自启"勾选项。HKCU\...\CurrentVersion\Run 值名 ttwm =
// 带引号 exe 路径；per-user、免管理员。任务计划程序路线非提权被拒
// （AGENTS.md），故选 Run 键。勾选状态每次开菜单时现查。

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

unsafe fn open_run_key() -> Option<HKEY> {
    let key = widen(RUN_KEY);
    let mut hkey = HKEY::default();
    let r = RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR(key.as_ptr()),
        None,
        KEY_ALL_ACCESS,
        &mut hkey,
    );
    if r.is_ok() {
        Some(hkey)
    } else {
        None
    }
}

unsafe fn autostart_is_on() -> bool {
    let Some(hkey) = open_run_key() else { return false };
    let name = widen("ttwm");
    let mut size: u32 = 0;
    let r = RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), None, None, None, Some(&mut size));
    let on = r.is_ok() && size > 0;
    let _ = RegCloseKey(hkey);
    on
}

unsafe fn autostart_set(on: bool) -> bool {
    let Some(hkey) = open_run_key() else { return false };
    let name = widen("ttwm");
    let ok = if on {
        match std::env::current_exe() {
            Ok(exe) => {
                let quoted = format!("\"{}\"", exe.to_string_lossy());
                let v: Vec<u16> = quoted.encode_utf16().collect();
                let bytes =
                    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) };
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes)).is_ok()
            }
            Err(_) => false,
        }
    } else {
        RegDeleteValueW(hkey, PCWSTR(name.as_ptr())).is_ok()
    };
    let _ = RegCloseKey(hkey);
    ok
}

/// 读 Run 键原始值（可能带引号）；None = 值不存在（= 从未勾选自启）
unsafe fn autostart_get_raw() -> Option<String> {
    let hkey = open_run_key()?;
    let name = widen("ttwm");
    let mut size: u32 = 0;
    let r = RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), None, None, None, Some(&mut size));
    if !r.is_ok() || size == 0 {
        let _ = RegCloseKey(hkey);
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let r = RegQueryValueExW(
        hkey,
        PCWSTR(name.as_ptr()),
        None,
        None,
        Some(buf.as_mut_ptr()),
        Some(&mut size),
    );
    let _ = RegCloseKey(hkey);
    if !r.is_ok() {
        return None;
    }
    let words = (size as usize).min(buf.len()) / 2;
    let u16s: Vec<u16> = buf[..words * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(
        String::from_utf16_lossy(&u16s)
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// Run 值（原始、可能带引号）与 exe 路径比对：去引号 + 大小写不敏感
/// （Windows 路径语义）。纯函数，单测覆盖。
fn run_value_matches(raw: &str, exe_path: &str) -> bool {
    raw.trim().trim_matches('"').eq_ignore_ascii_case(exe_path)
}

/// 自启自愈合（2027-01-01 分发场景修复）：Run 值存在（= 用户曾勾选自启）
/// 且与当前 exe 路径不一致（= 用户解压了新版本到新位置并运行）→ 改写为当前
/// 路径。否则重启后自启仍跑旧版本；旧目录被清理则自启静默失效。
/// Run 值不存在（从未勾选/已取消）→ 不创建，尊重用户意图。
unsafe fn autostart_self_heal() {
    let Some(raw) = autostart_get_raw() else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    let exe_str = exe.to_string_lossy().to_string();
    if run_value_matches(&raw, &exe_str) {
        return; // 已一致，no-op（日常启动零成本）
    }
    if autostart_set(true) {
        tlog!("[ttwm] autostart path healed: {raw} -> \"{exe_str}\"");
    } else {
        tlog!("[ttwm] autostart self-heal FAILED (registry write refused)");
    }
}

// ---------------------------------------------------------------- 热键 / 新终端

unsafe fn spawn_wt() {
    match Command::new(&cfg().new_terminal).spawn() {
        Ok(_) => tlog!("[ttwm] Win+/ -> wt.exe spawned"),
        Err(e) => tlog!("[ttwm] spawn wt.exe failed: {e}"),
    }
}

unsafe fn install_hotkeys(mhwnd: HWND) {
    let regs = [
        (HK_WIN_SLASH, MOD_WIN | MOD_NOREPEAT, VK_OEM_2),
        (HK_QUIT, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, VK_Q),
    ];
    for (id, mods, vk) in regs {
        let ok = RegisterHotKey(Some(mhwnd), id, mods, vk.0 as u32).is_ok();
        tlog!("[ttwm] hotkey id={id} mods={mods:?} vk={vk:?} -> {}", if ok { "OK" } else { "FAILED" });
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
        let hook = SetWinEventHook(ev, ev, None, Some(win_event_cb), 0, 0, 0);
        if (hook.0 as isize) != 0 {
            tlog!("[ttwm] hook {ev:#x} installed");
        } else {
            tlog!("[ttwm] hook {ev:#x} FAILED");
        }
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
            tlog!("[ttwm] PANIC in wnd_proc (msg={msg:#x}) — swallowed, WM survives");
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
        WM_TIMER if wp.0 as i32 == 2 => {
            // 拖动预览跟踪：WT 标题栏拖拽全程无 LOCATIONCHANGE WinEvent（实测），
            // 100ms 主动重算最近分区让绿罩跟手；预览已结束则自杀（兜底 DESTROY 路径）
            drain();
            let mut active = false;
            with_state(|st| active = st.drag_preview.is_some());
            if !active {
                let _ = KillTimer(Some(hwnd), 2);
            }
            LRESULT(0)
        }
        WM_PAINT if hwnd.0 as isize == OVERLAY_HWND.load(Ordering::Acquire) => {
            unsafe { paint_overlay(hwnd) };
            LRESULT(0)
        }
        WM_TRAY => {
            // lParam 低字 = 鼠标消息；坐标不拆 lParam（打包语义不可靠，
            // 拆出来菜单会飞——2026-12-31 用户实测）。回调时 GetCursorPos
            // = 鼠标当前屏幕位置，标准做法。
            let m = (lp.0 & 0xFFFF) as u32;
            if m == WM_RBUTTONUP || m == WM_CONTEXTMENU {
                let mut pt = POINT { x: 0, y: 0 };
                let _ = GetCursorPos(&mut pt);
                unsafe { show_tray_menu(hwnd, pt.x, pt.y) };
            }
            LRESULT(0)
        }
        WM_COMMAND if (wp.0 as u32 & 0xFFFF0000) == 0 => {
            // 托盘菜单命令（低字 = id）
            match wp.0 as u32 & 0xFFFF {
                MENU_EXIT => PostQuitMessage(0),
                MENU_AUTOSTART => {
                    let on = unsafe { autostart_is_on() };
                    let ok = unsafe { autostart_set(!on) };
                    tlog!("[ttwm] autostart -> {} (ok={})", !on, ok);
                }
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
                    tlog!("[ttwm] Win+/ -> intent monitor #{mi} ({src})");
                    spawn_wt();
                }
                _ => {}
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
    let class_name: Vec<u16> = "ttwm_msg_window\0".encode_utf16().collect();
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
    // v1.8.1：--dump-default-config <path> 写默认配置模板（打包脚本生成
    // CONFIG.EXAMPLE 用，避免示例与代码默认值漂移）；写完即退
    let args: Vec<String> = std::env::args().collect();
    // --version：版本戳速览（打印即退，不进主循环、不占单实例守卫；
    // windows subsystem 下无控制台时写 stdout 失败静默忽略，绝不 panic）
    if args.iter().any(|a| a == "--version") {
        use std::io::Write;
        let _ = writeln!(
            std::io::stdout(),
            "ttwm v{TTWM_VERSION} (commit {TTWM_COMMIT})"
        );
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--dump-default-config") {
        if let Some(path) = args.get(pos + 1) {
            let _ = std::fs::write(path, config::default_toml());
        }
        return;
    }
    // UI 语言检测（跟随系统，无选择器）+ 版本戳日志（用户上报问题即知版本/提交/语言）
    let lang = unsafe { GetUserDefaultLangID() };
    UI_ZH.store(langid_is_zh_hans(lang), Ordering::Release);
    // QA 语言覆盖（仅开发/QA，非用户选项——与"无语言选择器"契约一致）：
    // --ui-lang en|zh 强制界面语言，单机器做双语视觉验收。单实例守卫仍
    // 生效：要看强制语言的 UI，须先退出当前实例再带旗标启动。
    let mut qa_forced = false;
    if let Some(pos) = args.iter().position(|a| a == "--ui-lang") {
        match parse_ui_lang_override(args.get(pos + 1).map(|s| s.as_str())) {
            Some(forced) => {
                UI_ZH.store(forced, Ordering::Release);
                qa_forced = true;
            }
            None => tlog!("[ttwm] --ui-lang expects en|zh; using system detection"),
        }
    }
    tlog!(
        "[ttwm] starting ttwm v{TTWM_VERSION} (commit {TTWM_COMMIT}) ui={}{}",
        if UI_ZH.load(Ordering::Relaxed) { "zh-Hans" } else { "en" },
        if qa_forced {
            " (QA override: quit and run without --ui-lang to restore)"
        } else {
            ""
        }
    );
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // 单实例：TCP 端口守卫（绑定成功 = 首个实例；守卫随进程存活）
    let _instance_guard = match TcpListener::bind("127.0.0.1:47654") {
        Ok(l) => l,
        Err(_) => {
            tlog!("[ttwm] already running; exit");
            return;
        }
    };

    // 自启自愈合：解压新版到新位置运行后，Run 值自动跟随当前 exe
    // （仅首个实例执行；详见 autostart_self_heal 注释）
    unsafe { autostart_self_heal() };

    let Some(mhwnd) = (unsafe { create_msg_window() }) else {
        tlog!("[ttwm] FATAL: message window creation failed");
        return;
    };

    // v1.6：配置加载（首运行播种带注释默认模板到 ~/.ttwm/config.toml）
    let cpath = config::config_path();
    // v2.0.0 品牌迁移：旧 ~/.twm/config.toml 一次性拷贝（不丢用户条目）
    let legacy_cfg = {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        home.join(".twm").join("config.toml")
    };
    if !cpath.exists() && legacy_cfg.exists() {
        if let Some(dir) = cpath.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::copy(&legacy_cfg, &cpath).is_ok() {
            tlog!(
                "[ttwm] migrated legacy config {} -> {}",
                legacy_cfg.display(),
                cpath.display()
            );
        }
    }
    // v2.0.0：清理旧 Run 值名 twm（新名 ttwm；避免双值并存）
    unsafe {
        if let Some(hkey) = open_run_key() {
            let old = widen("twm");
            if RegQueryValueExW(hkey, PCWSTR(old.as_ptr()), None, None, None, None).is_ok() {
                let _ = RegDeleteValueW(hkey, PCWSTR(old.as_ptr()));
                tlog!("[ttwm] removed legacy Run value twm (renamed ttwm)");
            }
            let _ = RegCloseKey(hkey);
        }
    }
    let text = match std::fs::read_to_string(&cpath) {
        Ok(t) => t,
        Err(_) => {
            if let Some(dir) = cpath.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&cpath, config::default_toml());
            tlog!("[ttwm] config seeded: {}", cpath.display());
            config::default_toml()
        }
    };
    let cfg = config::parse(&text).unwrap_or_else(|e| {
        tlog!("[ttwm] config parse failed ({e}) -> fallback default whitelist");
        config::parse(&config::default_toml()).expect("default must parse")
    });
    tlog!(
        "[ttwm] whitelist {} entries; new_terminal={}",
        cfg.windows.len(),
        cfg.new_terminal
    );
    for w in &cfg.windows {
        tlog!("[ttwm]   whitelist: {} process={:?} class={:?}", w.name, w.process, w.class);
    }
    *CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    MAIN_HWND.store(mhwnd.0 as isize, Ordering::Release);
    unsafe { add_tray_icon(mhwnd) };

    unsafe {
        install_hooks();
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
            drag_offset: None,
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
            tlog!("[ttwm] overlay created {:#X}", ov.0 as isize);
        } else {
            tlog!("[ttwm] overlay creation FAILED");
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
            "[ttwm] init: {} monitor(s), {} managed window(s)",
            st.monitors.len(),
            st.managed.len()
        );
    }

    tlog!("[ttwm] ready. Win+/ 新终端 | 点击窗口移焦 | 拖动重排 | 托盘右键菜单 | Alt+Shift+Q 退出");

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
    tlog!("[ttwm] bye.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_strings_bilingual() {
        // 字符串表钉死：两种语言下每个 UI 串的确切内容（错字/放反/漏翻 = 红）
        UI_ZH.store(true, Ordering::Relaxed);
        assert_eq!(t_log(), "打开日志");
        assert_eq!(t_exit(), "退出");
        assert_eq!(t_auto(), "开机自启");
        assert_eq!(t_tip(), "轻量平铺窗口管理器");
        UI_ZH.store(false, Ordering::Relaxed);
        assert_eq!(t_log(), "Open log");
        assert_eq!(t_exit(), "Exit");
        assert_eq!(t_auto(), "Start at login");
        assert_eq!(t_tip(), "tiny tiling WM");
    }

    #[test]
    fn ui_lang_override_parse() {
        assert_eq!(parse_ui_lang_override(Some("zh")), Some(true));
        assert_eq!(parse_ui_lang_override(Some("en")), Some(false));
        assert_eq!(parse_ui_lang_override(Some("fr")), None);
        assert_eq!(parse_ui_lang_override(None), None);
    }

    #[test]
    fn run_value_match() {
        // Run 值带引号（写入格式）= 一致
        assert!(run_value_matches("\"D:\\a\\ttwm.exe\"", "D:\\a\\ttwm.exe"));
        // 无引号也认
        assert!(run_value_matches("D:\\a\\ttwm.exe", "D:\\a\\ttwm.exe"));
        // 大小写不敏感（Windows 路径语义）
        assert!(run_value_matches("\"d:\\A\\ttwm.exe\"", "D:\\a\\ttwm.exe"));
        // 路径不同 = 需自愈
        assert!(!run_value_matches("\"D:\\b\\ttwm.exe\"", "D:\\a\\ttwm.exe"));
        // 空值不匹配
        assert!(!run_value_matches("", "D:\\a\\ttwm.exe"));
    }

    #[test]
    fn zh_hans_detection() {
        // 简体：国服 / 新加坡 → 中文界面
        assert!(langid_is_zh_hans(0x0804));
        assert!(langid_is_zh_hans(0x0C04));
        // 英语（美/英）→ 英文界面
        assert!(!langid_is_zh_hans(0x0409));
        assert!(!langid_is_zh_hans(0x0809));
        // 繁体（台/港）→ 英文（规格：只支持英语/简体中文）
        assert!(!langid_is_zh_hans(0x0404));
        assert!(!langid_is_zh_hans(0x1004));
    }
}
