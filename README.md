# LaunchDeck

[![Release](https://github.com/BakhtiyorIsmailov/launchdeck/actions/workflows/release.yml/badge.svg)](https://github.com/BakhtiyorIsmailov/launchdeck/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
![Platform: Windows 10/11 x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4)
![Built with Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Win32%20%2B%20Direct2D-orange)

An ultra-lightweight native **Rust** Windows Start Menu, **Dynamic Island**, and **desktop AI token management**, zero WebView2, zero Electron.

## Why LaunchDeck?
- **Native Win32 + Direct2D/DirectWrite**: Pure software rendering with zero GPU driver context overhead and zero browser runtime (`~1.5 MB` single `.exe`).
- **0.00% idle CPU**: Event-driven `GetMessageW` loop with zero background polling loops or resting timers.
- **Tiny memory footprint**: Releases panel surfaces and icon cache on hide and trims the idle working set (`trim_ram_on_hide = true`).
- **Unified Glossy Obsidian UI & 6 Themes**: *Obsidian (Default)*, *OLED Black*, *Frosted Glass*, *Midnight*, *Slate*, and *Light* — matching specular glass highlights across both the Island and main panel.
- **Built-in Clock, Spotify/Media, News & Opt-in Weather**:
  - **Live Clock & Date** (`show_clock`, `clock_24h`, `show_date`, `clock_show_seconds`): minute-aligned `GetLocalTime` timer (`0%` idle CPU) in the Island & panel header.
  - **Spotify & Media Controls** (`show_media`): zero-crate window-title detection for Spotify, YouTube / YouTube Music, and VLC with clickable **⏮ / ⏯ / ⏭** buttons directly inside the expanded Dynamic Island (uses standard `VK_MEDIA_*` keys).
  - **Opt-in News Ticker** (`show_news = false` default): scrolling RSS/Atom marquee headlines with `1/N` counter and click-to-open inside the Dynamic Island.
  - **Opt-in Weather** (`show_weather = false` default): keyless **Open-Meteo** HTTPS via native Windows `winhttp.dll` (`weather_city`, `weather_lat`/`lon`, `weather_unit`, `weather_refresh_mins`). Zero network calls while disabled or without a city.
- **Tasks, Quick Capture & Quota Renewal Alerts**: Dedicated **Tasks** tab for To-Do items, Notes, and timed Reminders (`reminders.tsv`), DPI-locked `+` Quick Tasks bubble beside the Island, and automatic before-reset nudges (`7D` at `2d/1d/6h/1h`, `5H <30%`).
- **Today's Sessions & AI Completion Toasts**: Dedicated **Sessions** tab listing active AI agent chats since midnight, plus OS-event (`FindFirstChangeNotificationW`) iPhone-style Dynamic Island completion toasts (`CL`/`CX`/`A1`–`A4`/`DA`).
- **History Analytics & Daily Archiver** (`[archive] enabled = false` default): Dedicated **History** tab with `7D | 30D | 90D | 1Y | All` filters, KPI cards, Daily Token Burn chart, Peak Local Hours histogram, Account & Workspace breakdowns, Quota Reset History, streaming compact/raw/metadata backup, secret-prefix redaction, `tar.gz` closed-month compression, retention/process controls (`30d`–`5y` / `Forever`, cancel, prune), and headless `--archive-now`.
- **Drag-and-Drop & Framed Matrix Grid**: Reorder tiles directly on **Pinned** or any custom page, drag tiles onto sidebar pages to move/pin, right-click to move across sections/pages, or flip any page to **`⊞ Matrix`** mode for free `(row, col)` placement and direct swapping.
- **Live Monitor DPI & One-Click Settings**: Per-monitor live `GetDpiForMonitor` scaling (prevents shrink/mismatch after external display switches) and a built-in **Settings** tab (also opened directly from the top-right sliders icon) that saves instantly to `config.toml`.
- **Floating Dynamic Island & Flush Notch Dock** (`island_style = "pill" | "notch"`, `island_indicator = "dots" | "rings"`): Compact obsidian capsule with smooth `180 ms` single-DIB ease-out hover morphing, hover-out grace, live `G` (Gemini) / `C` (Claude/GPT) pool splits, multi-monitor placement (`primary`, `cursor`, `index:N`), and fullscreen auto-hide (`Alt+Space` still opens).
- **12 Standard Tool Groups** (`hide_missing = true`) + scrollable auto-compacting sidebar: *Tools, Limits, Dev, Research, Office, Web & Comms, System, Design & Media, Data & API, Security, Games, Utilities*.
- **Quick Productivity Modules (Zero Polling)**:
  - **Drag-and-drop File Shelf** (reference-only, `CF_HDROP` copy-file support).
  - **Opt-in Memory-Only Clipboard History** (`clipboard_history = true`, skips KeePass / Bitwarden / 1Password / cloud-excluded items).
  - **On-Demand Focus / Pomodoro Timer** (`t 25m` — `KillTimer` immediately at rest).
- **Instant Search & Command Prefixes**: `=` calculator, `>` run shell command, `?` web search (DuckDuckGo), `t 25m` focus timer, `city <name>` set weather city, `media` / `spotify` playback shortcuts, `kill <name>` process list/terminate, `clip [filter]` clipboard search, plus optional native `shell:AppsFolder` UWP indexing (`scan_uwp_apps = false`).
- **Built-in Local Usage & Limit Monitor**: Zero-token local log tallying (`usage-files.tsv`, cached `winsqlite3.dll`), best-headroom hint, `5H`/`7D` reset countdowns, tabular numerals, stale (`~`) / cached markers, and configurable `short` / `match_items` under `[monitor.accounts]`.

## Install

### Option 1 — Download Release
1. Download `launchdeck-v*-windows-x64.zip` from **[Releases](https://github.com/BakhtiyorIsmailov/launchdeck/releases)**.
2. Extract it and run:
```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```
See [INSTALL.md](INSTALL.md) for details.

### Option 2 — Build from Source
Requires Rust (MSVC toolchain) and Visual Studio C++ Build Tools:
```powershell
git clone https://github.com/BakhtiyorIsmailov/launchdeck.git
cd launchdeck
cargo build --release --locked
```
Output: `target\release\launchdeck.exe`. Pass `--hidden` on startup to launch silently to the Dynamic Island and system tray.

## Triggers & Controls
- **Dynamic Island / edge button** (`edge_button = "island" | "left" | "right" | "hidden"`, `panel_anchor = "top-center" | "top-left" | "top-right" | "bottom-left" | "bottom-right" | "center" | "edge"`). Right-click for mode switching, **Refresh Limits**, **Start with Windows**, and **Exit**.
- **Global hotkey**: Default `Alt+Space` (falls back to `Ctrl+Shift+Space` / `Ctrl+Alt+Space` if occupied).
- **System tray icon**: Left-click to toggle, right-click for Reload Config, Edit `config.toml`, Rescan Apps, **Start with Windows**, and Exit.

### Keyboard Shortcuts (while open)
- **Type anywhere** — instant search across all pages + Start Menu `All Apps`
- `Ctrl+1` .. `Ctrl+9`, `Ctrl+0` — switch pages directly (pages 1–10)
- `Tab` / `Shift+Tab` — cycle pages
- `↑` / `↓` / `←` / `→` — move card selection
- `Enter` — launch selected card
- `PageUp` / `PageDown` / mouse wheel — scroll
- `Ctrl+Backspace` — clear search · `Esc` — clear search or hide

## Configuration (`config.toml`)
- Portable lookup: `<exe_dir>\config.toml` → repo root `config.toml` → `%APPDATA%\LaunchDeck\config.toml`.
- Expands `%LOCALAPPDATA%`, `%PROGRAMFILES%`, `%PROGRAMFILES(X86)%`, `%APPDATA%`, and `%USERPROFILE%`.
- Item kinds: `app`, `cli`, `uwp` (`shell:AppsFolder\...`), `url`, and `system` (`builtin:explorer`, `builtin:terminal`, `builtin:settings`, `builtin:taskmgr`, `builtin:control`, `builtin:lock`).
- Atomic saves (`.tmp` + `sync_all()` + `MoveFileExW` retry) with automatic backup to `config.toml.corrupt` if a manual edit fails to parse.

## Privacy & Security
- **Zero telemetry, zero analytics, and zero network calls by default** (optional keyless Open-Meteo HTTPS only when you enable Weather and configure a city/coordinates).
- **Never reads credentials, cookies, or Windows Credential Manager entries.**
- **Unsigned binary notice**: Release binaries are built publicly via [GitHub Actions](.github/workflows/release.yml) with `SHA256SUMS.txt`. Because the executable is not code-signed yet, Windows SmartScreen or Smart App Control may warn on first run — you can verify the SHA-256 hash or build from source in one command.

## Code Signing Policy
- **Free code signing** is planned / provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) (application pending).
- **Roles**: Committer, reviewer, and approver — `@BakhtiyorIsmailov` (solo maintainer). All signed binaries will be built strictly from tagged commits on `main` via public GitHub Actions ([`.github/workflows/release.yml`](.github/workflows/release.yml)).
- **Privacy**: This project does not transmit telemetry or user data to external servers (optional Weather sends only city/coordinates to Open-Meteo when enabled).

## License
[MIT](LICENSE) © 2026 Bakhtiyor Ismailov
