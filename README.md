# LaunchDeck

[![Release](https://github.com/BakhtiyorIsmailov/launchdeck/actions/workflows/release.yml/badge.svg)](https://github.com/BakhtiyorIsmailov/launchdeck/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
![Platform: Windows 10/11 x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4)
![Built with Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Win32%20%2B%20Direct2D-orange)

An ultra-lightweight native **Rust** Windows Start Menu, **Dynamic Island**, and **desktop AI token management** launcher — **~800 KB** binary, **< 30 MB RAM** (`< 0.1%` on 32 GB), **`0%` idle CPU**, zero WebView2, zero Electron.

## Why LaunchDeck?
- **Native Win32 + Direct2D/DirectWrite**: Pure software rendering with zero GPU driver context overhead and zero browser runtime.
- **0.00% idle CPU**: Event-driven `GetMessageW` loop with no background polling loops or timers.
- **Tiny memory footprint**: Panel surface and icon cache are released whenever the menu is hidden.
- **Floating Dynamic Island** (`edge_button = "island"`): Compact `74×28` obsidian capsule at top-center rendered with `UpdateLayeredWindow` (premultiplied ARGB + grayscale AA, zero outer DWM border). Hover to expand live status bars (splits Gemini `G` and Claude/GPT `C` pools), auto-hides during fullscreen games/movies (`Alt+Space` still opens the menu), and click to drop the menu underneath.
- **12 Standard Tool Groups** (`hide_missing = true`): *Tools, Limits, Dev, Research, Office, Web & Comms, System, Design & Media, Data & API, Security, Games, Utilities* — any group with zero installed apps on your PC hides automatically.
- **Instant Search & All Apps**: Live-scans Windows Start Menu shortcuts alongside your grouped pages.
- **Built-in Local Usage & Limit Monitor**: Reads local log files incrementally (`usage-files.tsv`, `winsqlite3.dll` cached via `OnceLock`) and lets you right-click any **Limits** card to open its app or CLI directly.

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
- `Ctrl+1` .. `Ctrl+9` — switch pages directly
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
- **Zero telemetry, zero analytics, zero network calls** from LaunchDeck itself.
- **Never reads credentials, cookies, or Windows Credential Manager entries.**
- **Unsigned binary notice**: Release binaries are built publicly via [GitHub Actions](.github/workflows/release.yml) with `SHA256SUMS.txt`. Because the executable is not code-signed yet, Windows SmartScreen or Smart App Control may warn on first run — you can verify the SHA-256 hash or build from source in one command.

## Code Signing Policy
- **Free code signing** is planned / provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) (application pending).
- **Roles**: Committer, reviewer, and approver — `@BakhtiyorIsmailov` (solo maintainer). All signed binaries will be built strictly from tagged commits on `main` via public GitHub Actions ([`.github/workflows/release.yml`](.github/workflows/release.yml)).
- **Privacy**: This project does not transmit any user data to external servers.

## License
[MIT](LICENSE) © 2026 Bakhtiyor Ismailov
