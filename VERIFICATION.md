# ttwm 验证清单（VERIFICATION.md）

**规则（用户定，2026-12-31）**：每次改版（任何 commit）必须按本清单跑一遍，
并在回复中附结果报告（逐项 PASS/FAIL/PENDING + 证据）。**帕累托原则**：
修复/新功能只允许加法式或精度保持式改动；已验收行为不得回退；清单即回退检测器。
历史教训：v1.6 把白名单匹配从 class 精确改 OR 进程名 → 辅助顶层窗
（DesktopWindowXamlSource / 空标题）被收编占槽、真窗被挤走（帕累托违规），
v1.6.2 以 AND 交集语义修复。

执行环境：Windows 11 双屏（主屏 3840x2160 + 副屏 2560x1440 系）；
ttwm 以 release 二进制运行；日志 = `%LOCALAPPDATA%\ttwm\ttwm.log`。

## A. 构建与单测

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| A1 | 单测 | `cargo test --lib` | 全过（layout + config） |
| A2 | 构建 | `cargo build --release --bin ttwm` | 0 error 0 warning |

## B. 启动sanity（日志）

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| B1 | 配置播种/加载 | 首运行删 `~/.ttwm/config.toml` 后启动 | 日志 `config seeded` + 白名单条目数正确；二次启动 `config` 加载无 seeded |
| B2 | 钩子/热键/托盘 | 日志 | WinEvent 6 钩子 + hotkey id=5/6 + `tray icon added`；**无** mouse/kb LL 钩子行（v1.5 已删） |
| B3 | 绿环初始化 | 日志 `overlay show mode=0` | 有（前台被管窗上环） |

## C. 精度守卫（帕累托核心）

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| C1 | 无辅助窗收编 | 日志 grep `manage` | **不得出现** `DesktopWindowXamlSource` / 空标题 / 非白名单进程窗；manage 行 = 真实终端窗 |
| C2 | 白名单精确性 | config.rs 单测（AND 语义用例） | XAML island（process 命中 class 不命中）不匹配；主窗两键命中匹配 |

## D. 平铺行为

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| D1 | 槽位正确 | 截屏 + probe/枚举矩形 vs slots(n) | 每窗中心落在其排名槽内；无缝隙异常 |
| D2 | 无关窗不干预 | 截屏 | 非白名单窗（Obsidian/VSCode/PowerPoint 等）位置不被 ttwm 改动 |
| D3 | 关窗回缩 | 关一个被管窗 | 其余按创建序回缩不留洞；日志 `unmanage ... 回缩重排` |
| D4 | 最小化槽位保留 | 最小化一窗 | 其余不动；还原回原槽 |
| D5 | 无事件风暴 | 日志 1s 采样 | LOCATIONCHANGE/drain 无每秒数百自激 |

## E. 焦点绿环

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| E1 | 四边+零泄漏 | 截屏像素扫描（G>150 且 G>R+60 且 G>B+60）环四边 2px、环外 1px 无绿 | 16/16 |
| E2 | 环随焦点 | 点击/切换焦点 | 环跟随新焦点窗 |
| E3 | 焦点离开隐藏 | 焦点到非白名单窗 | 环隐藏 |
| E4 | 新窗聚焦有环 | Win+/ 新窗 | 新窗有环（FOREGROUND/manage 竞态自愈） |

## F. 交互

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| F1 | 标题栏拖拽预览+重排 | 真鼠标或合成拖拽 | 拖中绿罩高亮落点分区；放手吸附+排名序重排（日志 `drag rank`） |
| F2 | Win+/ 意图屏 | 光标放副屏按 Win+/ | 日志 `intent monitor #0 (cursor)`；新窗落副屏 |
| F3 | 托盘菜单 | 右键托盘 | 菜单四项；开机自启勾选写/删 HKCU Run 值 `ttwm` |
| F6 | 自定义 app 手动收编 | 任务管理器进程名→配置→重启 | app 窗入局平铺 + 日志 `manage ... class=... process=...` 行 |
| F4 | 无控制台 | 双击 exe / 后台启动 | 无控制台窗口；`MainWindowHandle` 非 ConsoleWindowClass |
| F5 | 单实例 | 二次启动 | 第二实例静默退出（`already running`） |

## G. 分发边界

| # | 项 | 方法 | 通过标准 |
|---|---|------|---------|
| G1 | 分发物清单 | tools/package.ps1 产物检查 | ttwm.exe + README.md + CONFIG.EXAMPLE.TOML + SHA256SUMS.txt（用户定原则）；tools/ 与 dist/ 不入库 |

## 报告模板

报告写 `verification-reports/v<Version>.md`（**local-only，不进 git**——
用户定 2026-12-31；.gitignore 已排除）。`tools/verify.ps1 -Version X.Y.Z`
跑自动项并写报告（AUTO 段标记保护，人工补填段重跑不毁）。

```
## 验证报告 v<X.Y.Z>（commit <hash>）
- A1 .. G1: PASS/FAIL/PENDING（证据：日志行/截图路径/像素结果）
- PENDING 项说明：为何未跑（如真鼠标项需用户手测）
- 帕累托自检：本次改动是否触碰已验收行为路径？（是→列出回归点并验证）
```
