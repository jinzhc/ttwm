# ttwm — 轻量 Windows 平铺窗口管理器

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/jinzhc/ttwm)](https://github.com/jinzhc/ttwm/releases)

> **ttwm** — a tiny tiling window manager for Windows, built for AI coding agent terminals. Single self-contained exe, zero dependencies.

**中文** | [English](README.md)

单文件 exe，无安装、无运行时依赖、免管理员。把白名单终端/TUI 宿主窗口按
规范布局自动平铺；其余窗口完全不干预。

## 功能亮点

一句话：**一个你几乎感觉不到它存在、却处处讲道理的平铺 WM**——极小、极快、
极安静、极有原则。

- **焦点窗自动加绿边框**：聚焦窗永远带 2px 亮绿描边——多终端/多屏工作流里，
  "哪个窗口是焦点"不再是猜谜游戏，扫一眼即定。自绘 overlay 实现（非系统
  描边 API）：**任何应用擦不掉、屏幕边缘切不断、焦点变化实时跟随**（含事件
  竞态自愈）。九宫格里找焦点，从此零成本。
- **~450KB 单 exe 就是全部**：免安装、免运行时（CRT 静态链接，不需要
  VCRedist/.NET/任何东西）、免管理员。拷到任意 Win10/11 机器，解压、双击、
  开跑——比手机里一张压缩照片还小。
- **开箱即平铺，零配置**：首运行自动播种配置；默认白名单覆盖主流终端
  （Windows Terminal / ELY / Warp / Alacritty / Hyper / Kitty / cmd /
  powershell / pwsh）。打开即平铺，不用先读手册。
- **放手前就看见落点**：拖标题栏重排时，亮绿边框实时高亮"放手后落哪个
  分区"。所见即所得，没有惊喜也没有惊吓。
- **布局有原则，关闭不留洞**：n 窗永远规范分区（顺时针 2×2 / 均衡网格）；
  关窗其余自动回缩补位；最小化/最大化**槽位保留**——Win+D 全部最小化再
  全部还原，原位归队，不连环跳。
- **快而安静**：重排 WM 侧发出 <16ms、视觉收敛 ≤2 帧（实测达标）；空闲
  CPU≈0——纯事件驱动零轮询，你感觉不到它在运行。
- **边界感极强**：白名单外的窗口**碰都不碰**——不平铺、不缩放、不挪动、
  不改 z-order、不 cloak。它只管你交给它管的。
- **不抢你的快捷键**：不含任何全局低层钩子——不吞其他应用的快捷键。
  连"焦点切换"的 Alt+方向键都为了把资源管理器的 Alt+Up 还给你而删除了。
- **安静常驻**：无控制台窗口、通知区托盘常驻；开机自启=托盘一个勾选项
  （per-user，免管理员）；右键托盘即达日志/退出。
- **分发=发一个 zip**：exe + 手册 + 配置示例 + SHA256 自证。Store 版/便携版/
  任意安装目录都命中（进程名匹配，与安装路径无关）。
- **出事可追**：日志实时落盘（`%LOCALAPPDATA%\ttwm\ttwm.log`）、单实例守卫
  防双开、回调 panic 防护（崩溃时 WM 存活不留僵尸窗口）。

## 快速开始

1. 双击 `ttwm.exe`（无控制台窗口，后台运行；通知区出现绿色环图标）。
2. 通知区右键图标 = 菜单：**打开日志 / 开机自启 / 退出**。
3. 热键：

   | 组合键 | 作用 |
   |---|---|
   | `Win+/` | 新开一个终端（启动 `new_terminal` 配置项，默认 wt.exe；开在光标所在屏/焦点屏） |
   | `Alt+Shift+Q` | 退出 ttwm（窗口还原为浮动，不留僵尸） |
   | 鼠标点击窗口 | 切换焦点（绿环标记当前焦点窗） |

   > 注意：`Alt+方向` **不是**热键（v1.5.5 起删除：全局注册会吞掉资源管理器
   > 等应用的 Alt+Up/Left/Right）。移焦 = 鼠标点击。

4. **拖动重排**：按住窗口**标题栏**拖动 → 亮绿边框高亮"放手后落哪个分区"
   → 放手吸附入槽并按排名序重排。跨屏拖动 = 主动离场（移出布局、落点浮动）。

## 布局语义

- n=1：占满工作区；n=2：左右分；n=3：左整列 + 右上 + 右下；n=4：顺时针 2×2；
  n≥5：均衡网格（行优先，末行不满横向拉伸）。
- 关闭某窗 = 除名，其余按创建序回缩，**不留洞**；每屏独立计算。
- 最小化/最大化 = 槽位保留（不摆位），还原自动回槽。
- 单屏 9 个是已验证目标形态（主屏每窗 ≥1280×692）。

## 配置（`~/.ttwm/config.toml`）

首运行自动在用户根目录 `.ttwm/` 播种带注释的默认模板——**打开它就是一份说明书**。
改完**重启 ttwm 生效**。格式 TOML（有注释、无缩进陷阱、显式引号）。

```toml
new_terminal = "wt.exe"   # Win+/ 启动的目标

[[window]]                # 一条白名单 = 一个 app
name = "Windows Terminal" # 仅日志/可读性用
process = "WindowsTerminal.exe"  # 进程映像 basename：大小写不敏感、
                                # 与安装路径无关（Store/便携版/任意目录都命中）
```

匹配规则：

- 条目内 `class` / `process` **任一命中**即匹配；条目间取**并集**。
- `process` 是主键：Electron 系应用窗口类全共享 `Chrome_WidgetWin_1`、
  ELYTerminal 与 Zed 编辑器共享 `Zed::Window`——类名会撞车，进程名不会。
- `class` 是补充键（可选），适合进程名不固定的场景。
- `process` 可写字符串或数组：`process = ["wezterm-gui.exe", "wezterm.exe"]`。
- 白名单外的窗口**完全不动**（不平铺、不缩放、不挪动、不改 z-order）。
- 配置解析失败 = 记日志 + 回落内置默认白名单（平铺永不死）。

默认清单 = Windows Terminal / ELYTerminal / Warp / Alacritty / Hyper / Kitty /
cmd.exe / powershell.exe / pwsh.exe（可选示例注释在模板里：WezTerm、mintty）。

不知道某个 app 的进程名/类名？仓库 `tools/probe-windows.ps1`（**开发自测脚本，
不随分发**）开着目标 app 跑一下，dump 全部顶层窗的 class + 进程名。

## 如何将自定义 app 纳入平铺 scope

1. **查进程名**：打开目标 app → 任务管理器 → "详细信息"页 → 找到它的进程名
   （如 `arke.exe`）。
2. **写配置**：`~/.ttwm/config.toml` 加一条：
   ```toml
   [[window]]
   name = "My App"          # 仅日志/可读性用
   process = "arke.exe"     # 进程映像 basename：大小写不敏感、与安装路径无关
   ```
   `class` 是可选精度键（见下），不写就只按进程名匹配。
3. **重启 ttwm**（配置启动时加载）。
4. **验证**：启动该 app → 窗自动入局平铺；日志（`%LOCALAPPDATA%\ttwm\ttwm.log`）
   出现 `manage 0x... '标题' class=... process=... (monitor #N)` 即成功。
   **这行的 class/process 是 ttwm 自读的准确值**——想要精度（防同进程辅助窗
   误收编，见下）时把日志里的 `class=` 抄进配置条目即可，全程零工具。

匹配规则：

- 条目内 `class` 与 `process` **同时存在取交集（AND）**；只其一则单键匹配；
  条目间取并集；全部大小写不敏感。
- **精度建议**：同进程可能有辅助顶层窗（XAML island、隐藏工具窗）——填上
  `class` 做 AND 可避免把它们误收编占槽（v1.6 教训：OR 语义曾把 WT 的
  XAML island 收编，薄条占槽挤走真窗）。class 值从第 4 步的 manage 日志行抄。
- `process` 只写 basename（不带路径）→ Store 版/便携版/任意安装目录都命中。
- **裸 process 条目是坑**：系统 shell 窗（任务栏/桌面/溢出岛等）常与目标 app
  同进程（如 explorer.exe）——只写 process 会连它们一起收编。ttwm 有 shell
  类黑名单兜底（任务栏/桌面等永不入局），但精确起见**建议必带 class**
  （值从第 4 步 manage 日志行抄）。
- 跑在终端里的 TUI app 无需单独配置：随终端窗平铺自动覆盖。
- app 改名/更新映像名后需同步改配置（basename 完全匹配）。

## 日志与取证

- 日志：`%LOCALAPPDATA%\ttwm\ttwm.log`（每会话截断；托盘"打开日志"直取）。
- 崩溃取证：随包可选 `ttwm.pdb`（调试符号，不影响运行）。

## 开机自启

托盘菜单"开机自启"勾选项 = 写 HKCU `...\CurrentVersion\Run`（per-user、
免管理员）。**下次登录生效**；值里存 exe 绝对路径，且**自动跟随**：以后
把新版本解压到别处运行，ttwm 启动时会自动把路径改写为当前 exe——自启永远
跑你在用的版本，无需重新勾选。

## 分发说明

- **分发包** = `ttwm.exe` + `README.md` + `CONFIG.EXAMPLE.TOML` +
  `SHA256SUMS.txt`（`tools/package.ps1` 产出 zip；用户定原则）。
  注：配置格式为 TOML（v1.6 裁决），故示例文件名 `.TOML`。
- `tools/*.ps1`（probe-windows / release 等）= 仓库开发/测试脚本，**不进分发**。
- 未签名 exe：SmartScreen 可能首跑警告（"更多信息 → 仍要运行"）；公司机器
  EDR 可能隔离——需加白/签名，非 ttwm 缺陷。
- 互斥：勿与 GlazeWM 等其他窗口管理器同跑。

## 已知限制

- 跨屏拖动：已知问题，冻结待专项（落点判定/收编行为暂不符合预期）。
- Alt+drag（PowerToys Move 兼容）：明确不支持（钩子链抢不过 PowerToys；
  即使 PowerToys 移除也不做该手势）。只支持标题栏拖动。
- 白名单只含终端/TUI 宿主；TUI app 跑在终端窗内部，随终端平铺自动覆盖。
