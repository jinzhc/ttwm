# ttwm — a tiny tiling window manager for Windows

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/jinzhc/ttwm)](https://github.com/jinzhc/ttwm/releases)

> **ttwm** — a tiny tiling window manager for Windows, built for AI coding agent terminals. Single self-contained exe, zero dependencies.

English | [中文](README.zh.md)

A single exe: no installer, no runtime dependencies, no admin rights. It
auto-tiles whitelisted terminal / TUI-host windows into a canonical layout;
every other window is left completely untouched.

## Feature highlights

In one sentence: **a tiling WM you barely notice — yet it behaves sensibly
everywhere.** Tiny, fast, quiet, principled.

- **The focused window always wears a green border**: a 2px bright-green
  outline marks the focused window — in multi-terminal / multi-monitor
  workflows, "which window has focus" is never a guessing game; one glance
  settles it. Drawn with a custom overlay (not the system border API):
  **no app can erase it, screen edges can't clip it, and it follows focus
  changes in real time** (including event-race self-healing). Finding focus
  in a 3×3 grid costs zero effort.
- **A ~450KB single exe is the whole thing**: no installer, no runtime (CRT
  statically linked — no VCRedist / .NET / anything), no admin. Copy it to any
  Win10/11 machine, unzip, double-click, done — smaller than a compressed
  photo on your phone.
- **Tiles out of the box, zero configuration**: config is auto-seeded on first
  run; the default whitelist covers mainstream terminals (Windows Terminal /
  ELY / Warp / Alacritty / Hyper / Kitty / cmd / powershell / pwsh). Open a
  terminal, it tiles — no manual required.
- **See the landing spot before you let go**: while dragging by the title
  bar, a bright-green border highlights in real time the partition the window
  will land in. WYSIWYG — no surprises.
- **Principled layout, no holes on close**: n windows always occupy canonical
  partitions (clockwise 2×2 / balanced grid); closing a window makes the rest
  reflow with no holes; minimize / maximize **keeps the slot** — Win+D to
  minimize all, restore all, and everyone returns to the original slot. No
  chain-jumping.
- **Fast and quiet**: relayout dispatches in <16ms with visual convergence in
  ≤2 frames (measured); idle CPU ≈ 0 — pure event-driven, zero polling. You
  won't feel it running.
- **Strict boundaries**: windows outside the whitelist are **never touched** —
  no tiling, no resizing, no moving, no z-order changes, no cloaking. It
  manages only what you hand it.
- **No hotkey theft**: no global low-level hooks whatsoever — it never
  swallows other apps' shortcuts. Even the Alt+arrow focus hotkeys were
  removed (v1.5.5) to give Explorer's Alt+Up back to you.
- **Quiet residency**: no console window; lives in the notification-area tray;
  autostart = one tray checkbox (per-user, no admin); right-click the tray for
  log / exit.
- **Distribution = one zip**: exe + manual + config example + SHA256. Store
  builds / portable builds / any install directory all match (process-name
  matching, install-path independent).
- **Traceable when things go wrong**: real-time log file
  (`%LOCALAPPDATA%\ttwm\ttwm.log`), single-instance guard, callback panic
  guards (the WM survives crashes without leaving zombie windows).

## Quick start

1. Double-click `ttwm.exe` (no console window; runs in the background; a
   green-ring icon appears in the notification area).
2. Right-click the tray icon = menu: **Open log / Start at login / Exit**.
3. Hotkeys:

   | Keys | Action |
   |---|---|
   | `Win+/` | Open a new terminal (launches the `new_terminal` config, default wt.exe; opens on the cursor's / focused monitor) |
   | `Alt+Shift+Q` | Quit ttwm (windows restored to floating; no zombies) |
   | Mouse click on a window | Switch focus (the green ring marks the focused window) |

   > Note: `Alt+arrows` are **not** hotkeys (removed in v1.5.5: global
   > registration swallowed Explorer's Alt+Up/Left/Right and other apps'
   > shortcuts). Focus switching = mouse click.

4. **Drag to reorder**: hold a window's **title bar** and drag → a
   bright-green border highlights the partition it will land in → release to
   snap into the slot and reflow everyone by rank. Cross-monitor drag =
   intentional exit (removed from the layout; lands floating).

## Layout semantics

- n=1: fills the work area; n=2: left/right split; n=3: full-height left
  column + top-right + bottom-right; n=4: clockwise 2×2; n≥5: balanced grid
  (row-major; a short last row stretches horizontally).
- Closing a window = removal; the rest reflow in creation order — **no
  holes**; each monitor is computed independently.
- Minimize / maximize = slot kept (no repositioning); restoring returns the
  window to its slot.
- 9 windows on one screen is a verified target shape (≥1280×692 per window on
  the main screen).

## Configuration (`~/.ttwm/config.toml`)

On first run, a commented default template is auto-seeded in `%USERPROFILE%\.ttwm\`
— **the file itself is the manual**. Edit it, then **restart ttwm**. Format:
TOML (comments, no indentation traps, explicit quotes).

```toml
new_terminal = "wt.exe"   # target launched by Win+/

[[window]]                # one whitelist entry = one app
name = "Windows Terminal" # log / readability only
process = "WindowsTerminal.exe"  # process image basename: case-insensitive,
                                 # install-path independent (Store / portable / any directory)
```

Matching rules:

- Within an entry, `class` / `process` — **either matching** counts; across
  entries, **union**.
- `process` is the primary key: Electron apps all share the window class
  `Chrome_WidgetWin_1`, and ELYTerminal shares `Zed::Window` with the Zed
  editor — class names collide; process names don't.
- `class` is a supplementary key (optional), for cases where the process name
  is not fixed.
- `process` accepts a string or an array:
  `process = ["wezterm-gui.exe", "wezterm.exe"]`.
- Windows outside the whitelist are **completely untouched** (no tiling,
  resizing, moving, or z-order changes).
- Config parse failure = log + fallback to the built-in default whitelist
  (tiling never dies).

Default list = Windows Terminal / ELYTerminal / Warp / Alacritty / Hyper /
Kitty / cmd.exe / powershell.exe / pwsh.exe (optional commented examples in
the template: WezTerm, mintty).

Don't know an app's process / class name? Run `tools/probe-windows.ps1`
(**a dev/test script, not distributed**) with the target app open — it dumps
every top-level window's class + process name.

## Onboarding a custom app into the tiling scope

1. **Find the process name**: open the app → Task Manager → "Details" tab →
   note its process name (e.g. `arke.exe`).
2. **Add the config**: append an entry to `~/.ttwm/config.toml`:
   ```toml
   [[window]]
   name = "My App"          # log / readability only
   process = "arke.exe"     # process image basename: case-insensitive, path-independent
   ```
   `class` is an optional precision key (see below); omit it to match by
   process name only.
3. **Restart ttwm** (config loads at startup).
4. **Verify**: launch the app → its window tiles automatically; the log
   (`%LOCALAPPDATA%\ttwm\ttwm.log`) shows
   `manage 0x... 'title' class=... process=... (monitor #N)` — success.
   **The class/process values in that line are read by ttwm itself** — for
   precision (to prevent helper windows of the same process from being
   adopted by mistake, see below), copy the `class=` value from the log into
   the config entry. Zero tools needed end-to-end.

Matching rules:

- Within an entry, `class` and `process` **intersect (AND) when both are
  present**; either alone = single-key match; across entries, union; all
  case-insensitive.
- **Precision advice**: a process may own helper top-level windows (XAML
  islands, hidden tool windows) — filling in `class` for an AND avoids
  adopting them into slots (v1.6 lesson: OR semantics once adopted WT's XAML
  island — a thin strip occupied a slot and pushed out the real window).
  Copy the class value from step 4's manage log line.
- `process` takes the basename only (no path) → Store builds / portable
  builds / any install directory all match.
- **Bare process entries are a trap**: system shell windows (taskbar /
  desktop / overflow island) often share the process with the target app
  (e.g. explorer.exe) — process-only matching would adopt them too. ttwm has
  a shell-class deny list as a backstop (taskbar / desktop never enter), but
  for precision **always include a class** (copy it from step 4's manage log
  line).
- TUI apps running inside a terminal need no separate config: they're covered
  by the terminal window's tiling.
- If the app is renamed or its image name changes, update the config
  (basename is an exact match).

## Logs & forensics

- Log: `%LOCALAPPDATA%\ttwm\ttwm.log` (truncated per session; tray "Open log"
  opens it directly).
- Crash forensics: optional `ttwm.pdb` (debug symbols; doesn't affect runtime).

## Start at login

The tray menu's "Start at login" checkbox = writes HKCU
`...\CurrentVersion\Run` (per-user, no admin). **Takes effect at next logon**;
the value stores the exe's absolute path. **It follows you**: run a newer
version from another location (e.g. a freshly unzipped release) and ttwm
rewrites the path at startup — autostart always runs the version you're
actually using, no re-toggling needed.

## Distribution

- **Distribution package** = `ttwm.exe` + `README.md` + `CONFIG.EXAMPLE.TOML`
  + `SHA256SUMS.txt` (zipped by `tools/package.ps1`; a user-set principle).
  Note: the config format is TOML (v1.6 decision), hence the `.TOML` example
  filename.
- `tools/*.ps1` (probe-windows / release, etc.) = repo dev/test scripts,
  **not distributed**.
- Unsigned exe: SmartScreen may warn on first run ("More info → Run anyway");
  machines with strict EDR may quarantine it — whitelist or sign; not a ttwm
  defect.
- Mutual exclusion: don't run alongside GlazeWM or other window managers.

## Known limitations

- Cross-monitor drag: known issue, frozen pending dedicated work (drop
  detection / adoption behavior not yet as expected).
- Alt+drag (PowerToys Move compat): explicitly unsupported (the hook chain
  can't out-race PowerToys; the gesture won't be added even if PowerToys is
  removed). Title-bar drag only.
- The whitelist covers terminals / TUI hosts only; TUI apps run inside
  terminal windows and are covered by their tiling.
