//! twm 白名单配置（纯函数 + 单测）：`~/.twm/config.toml`
//!
//! v1.6 (2026-12-31)：白名单从硬编码 WT 单条 → 配置驱动多 app（用户拍板：
//! 同时支持多个终端/TUI 宿主；Win+/ 只启动指定 terminal；任何启动方式
//! （Start menu 等）的新窗都自动纳入平铺——匹配挂在 SHOW 事件上，天然
//! 启动方式无关）。
//!
//! 匹配主键 = **进程映像 basename**（路径无关：Store 安装/便携版/任意安装
//! 目录都命中；且绕开类名撞车：Electron 应用全共享 Chrome_WidgetWin_1，
//! ELYTerminal 与 Zed 编辑器共享 Zed::Window）。class 字段为补充键。
//! 条目内 class/process 任一命中即匹配，条目间取并集。
//!
//! 格式选 TOML 而非 YAML/JSON 的理由（小白友好度）：有注释（JSON 没有）、
//! 无缩进陷阱（YAML 的头号坑：缩进错即错、tab/space 混用即错）、字符串显式
//! 带引号（YAML 隐式类型坑如 `no` → false）。首次运行自动播种带注释的默认
//! 模板——小白打开就是一份能跑的说明书。

pub struct WindowEntry {
    pub name: String,
    pub class: Option<String>,
    pub process: Vec<String>,
}

impl WindowEntry {
    /// 匹配语义（v1.6.2 精度修复）：class 与 process **同时存在取交集（AND）**；
    /// 只其一则单键匹配；两者皆空不匹配任何窗。教训（2026-12-31 帕累托违规）：
    /// OR 语义会把白名单进程的辅助顶层窗（WT 的 DesktopWindowXamlSource XAML
    /// island、空标题窗）也收编进布局——薄条/黑带占槽挤走真窗。AND 保精度：
    /// 类名精确键（CASCADIA_HOSTING_WINDOW_CLASS 等）只命中主窗。
    pub fn matches(&self, class: Option<&str>, process: Option<&str>) -> bool {
        if self.class.is_none() && self.process.is_empty() {
            return false; // 双空条目不匹配任何窗（防空配置收编一切）
        }
        let class_ok = match self.class.as_deref() {
            Some(w) => class.map_or(false, |c| c.eq_ignore_ascii_case(w)),
            None => true,
        };
        let proc_ok = if self.process.is_empty() {
            true
        } else {
            match process {
                Some(p) => self.process.iter().any(|w| w.eq_ignore_ascii_case(p)),
                None => false,
            }
        };
        class_ok && proc_ok
    }
}

pub struct Config {
    pub new_terminal: String,
    pub windows: Vec<WindowEntry>,
}

impl Config {
    /// 并集匹配
    pub fn matches(&self, class: Option<&str>, process: Option<&str>) -> bool {
        self.windows.iter().any(|w| w.matches(class, process))
    }
}

/// 解析配置文本；报错带原因（启动时记日志）
pub fn parse(text: &str) -> Result<Config, String> {
    let v: toml::Value = text.parse().map_err(|e| format!("toml 解析失败: {e}"))?;
    let table = v.as_table().ok_or("配置根必须是 table")?;
    let new_terminal = table
        .get("new_terminal")
        .and_then(|t| t.as_str())
        .unwrap_or("wt.exe")
        .to_string();
    let mut windows = Vec::new();
    if let Some(arr) = table.get("window").and_then(|t| t.as_array()) {
        for (i, item) in arr.iter().enumerate() {
            let t = item
                .as_table()
                .ok_or_else(|| format!("window[{i}] 必须是 table"))?;
            let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let class = t
                .get("class")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
            let process = match t.get("process") {
                Some(toml::Value::String(s)) => vec![s.clone()],
                Some(toml::Value::Array(a)) => a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.to_string())
                    .collect(),
                _ => vec![],
            };
            windows.push(WindowEntry { name, class, process });
        }
    }
    Ok(Config { new_terminal, windows })
}

/// 默认配置模板（首次运行播种到 ~/.twm/config.toml）
///
/// 清单依据（2026-12-31 用户拍板）：个人 trio（wt/ely/warp）+ GitHub star
/// top5（实测：terminal 105.8k / alacritty 66.8k / warp 66.5k / hyper 44.7k /
/// kitty 36.3k；wezterm 30.2k 第六作可选示例）+ cmd/powershell/pwsh。
pub fn default_toml() -> String {
    r#"# twm 配置 — 白名单 + Win+/ 启动目标
# 格式：TOML。改完重启 twm 生效。
#
# 匹配规则：条目内 class 与 process **同时存在取交集（AND）**；只其一则单键
# 匹配；两者皆空不匹配任何窗。AND 保精度：白名单进程的辅助顶层窗（WT 的
# DesktopWindowXamlSource XAML island、空标题窗）类名不同 → 不会被收编。
# process = 进程映像 basename（大小写不敏感、与安装路径无关——装哪都命中）。
# class   = 窗口类名（精确键）。Electron 应用全共享 Chrome_WidgetWin_1、
#           ELYTerminal 撞 Zed 编辑器的 Zed::Window——class 必须配合 process
#           同条目 AND 使用才精确。

new_terminal = "wt.exe"  # Win+/ 启动的目标

# —— 默认白名单 ——
[[window]]
name = "Windows Terminal"
class = "CASCADIA_HOSTING_WINDOW_CLASS"
process = "WindowsTerminal.exe"

[[window]]
name = "ELYTerminal"
class = "Zed::Window"
process = "elyterminal.exe"  # class 撞 Zed 编辑器 → 必须 AND process 才精确

[[window]]
name = "Warp"  # 类名未知 → 只按 process（probe 拿到类名后可补 class 更精确）
process = "warp.exe"

[[window]]
name = "Alacritty"  # GitHub stars 66.8k
class = "Alacritty"
process = "alacritty.exe"

[[window]]
name = "Hyper"  # GitHub stars 44.7k（Electron：类名撞 Chrome → AND process）
class = "Chrome_WidgetWin_1"
process = "Hyper.exe"

[[window]]
name = "Kitty"  # GitHub stars 36.3k
class = "kitty"
process = "kitty.exe"

[[window]]
name = "Command Prompt"
class = "ConsoleWindowClass"
process = "cmd.exe"

[[window]]
name = "Windows PowerShell"
class = "ConsoleWindowClass"
process = "powershell.exe"

[[window]]
name = "PowerShell 7"
class = "ConsoleWindowClass"
process = "pwsh.exe"

# —— 可选示例（取消注释即生效）——
# [[window]]
# name = "WezTerm"  # GitHub stars 30.2k（第六名）
# class = "wezterm"
# process = ["wezterm-gui.exe", "wezterm.exe"]
#
# [[window]]
# name = "mintty"
# class = "mintty"
# process = "mintty.exe"
"#
    .to_string()
}

/// 配置路径：~/.twm/config.toml（用户根目录 .twm，用户指定）
pub fn config_path() -> std::path::PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    home.join(".twm").join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_parses_with_expected_entries() {
        let c = parse(&default_toml()).expect("default must parse");
        assert_eq!(c.new_terminal, "wt.exe");
        assert_eq!(c.windows.len(), 9);
        assert!(c.windows.iter().any(|w| w.name == "ELYTerminal"));
        assert!(c.windows.iter().any(|w| w.process.iter().any(|p| p == "cmd.exe")));
    }

    #[test]
    fn process_match_is_case_insensitive_and_path_free() {
        let c = parse(&default_toml()).unwrap();
        // Warp 条目无 class → 单 process 键匹配（大小写不敏感、路径无关）
        assert!(c.matches(None, Some("WARP.EXE")));
        // ELY 条目 class+process 双键 → 两键都传才匹配（AND 语义）
        assert!(c.matches(Some("Zed::Window"), Some("elyterminal.exe")));
        assert!(!c.matches(None, Some("elyterminal.exe"))); // 只传 process 不传 class → 不交
        assert!(!c.matches(None, Some("notepad.exe")));
    }

    #[test]
    fn class_match_works() {
        let toml = r#"
[[window]]
name = "wt"
class = "CASCADIA_HOSTING_WINDOW_CLASS"
"#;
        let c = parse(toml).unwrap();
        assert!(c.matches(Some("cascadia_hosting_window_class"), None));
        assert!(!c.matches(Some("OtherClass"), None));
    }

    #[test]
    fn process_array_supported() {
        let toml = r#"
[[window]]
name = "wez"
process = ["a.exe", "b.exe"]
"#;
        let c = parse(toml).unwrap();
        assert!(c.matches(None, Some("B.exe")));
    }

    #[test]
    fn missing_new_terminal_defaults() {
        let c = parse("[[window]]\nname=\"x\"\nprocess=\"x.exe\"\n").unwrap();
        assert_eq!(c.new_terminal, "wt.exe");
    }

    #[test]
    fn class_and_process_both_present_means_intersection() {
        // v1.6.2 精度修复核心用例：WT 进程的辅助顶层窗（XAML island）
        // process 命中但 class 不命中 → AND 语义下不得匹配（否则占槽挤走真窗）
        let c = parse(&default_toml()).unwrap();
        assert!(!c.matches(
            Some("DesktopWindowXamlSource"),
            Some("WindowsTerminal.exe")
        ));
        assert!(!c.matches(Some(""), Some("WindowsTerminal.exe")));
        // 真 WT 主窗两键都命中 → 匹配
        assert!(c.matches(
            Some("CASCADIA_HOSTING_WINDOW_CLASS"),
            Some("WindowsTerminal.exe")
        ));
        // cmd 控制台窗两键都命中 → 匹配
        assert!(c.matches(Some("ConsoleWindowClass"), Some("cmd.exe")));
        // 别的进程的 ConsoleWindowClass 不命中（process 不交）
        assert!(!c.matches(Some("ConsoleWindowClass"), Some("python.exe")));
    }

    #[test]
    fn empty_entry_matches_nothing() {
        let c = parse("[[window]]\nname = \"x\"\n").unwrap();
        assert!(!c.matches(Some("Anything"), Some("anything.exe")));
        assert!(!c.matches(None, None));
    }

    #[test]
    fn malformed_errors() {
        assert!(parse("this is not toml ===").is_err());
    }
}
