//! ttwm — 轻量高性能 Windows 平铺窗口管理器（规格：AGENTS.md）。
//!
//! 当前里程碑：纯布局引擎（layout）——规格全部例子已单测钉死。
//! Win32 后端（事件钩子 / 无闪屏摆位 / 热键吞没）在后续里程碑叠加。

pub mod config;
pub mod layout;