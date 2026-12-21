# LaunchDeck

Ultra-lightweight native Rust Windows Start Menu with grouped pages and desktop tool launchers.

## Design Goals
- **Pure Rust + Win32 + Direct2D/DirectWrite (software render target)** — zero WebView2, zero Electron, zero GPU driver context overhead.
- **0.00% idle CPU** — pure event-driven Win32 `GetMessageW` loop with no timers and no background polling; a short-lived worker thread reads usage when the panel opens.
- **Tiny RAM footprint** — releases the panel surface and icon bitmap cache whenever the menu is hidden.

## Triggers
1. **Dynamic Island / screen-edge button** (`edge_button = "island" | "left" | "right" | "hidden"`, `panel_anchor = "top-center" | "top-left" | "top-right" | "bottom-left" | "bottom-right" | "center" | "edge"`) — Dynamic Island sits top-center as a compact capsule showing live AI `% left` pills (widens on hover with mini-bars; click to drop the menu underneath). Left/Right edge modes can be dragged vertically to reposition. Right-click for mode switching, Refresh Limits, and Exit.
2. **Global hotkey** (default: `Alt+Space`, auto-falls back to `Ctrl+Shift+Space` / `Ctrl+Alt+Space` if occupied).
3. **System tray icon** — left-click to toggle, right-click for Reload Config, Edit `config.toml`, Rescan Installed Apps, Edge position, Start with Windows, and Exit.

## Keyboard Shortcuts (while open)
- **Type anywhere** — instant fuzzy-free prefix/substring search across all pages + Start Menu `All Apps`
- `Ctrl+1` .. `Ctrl+9` — switch pages directly
- `Tab` / `Shift+Tab` — cycle pages
- `↑` / `↓` / `←` / `→` — move card selection
- `Enter` — launch selected card
- `PageUp` / `PageDown` or mouse wheel — scroll
- `Ctrl+Backspace` — clear search
- `Esc` — clear search, or hide the menu

## Usage and limits
The **Limits** page shows 5-hour and weekly limits (Claude Code, Codex, Antigravity) and token use for other local tools. It reads local logs and runs the official `claude` and `agy` commands; it never reads credentials. `agy` runs only when you click a card or **Check limits now**. Accounts are listed under `[monitor]` in `config.toml`.

## Configuration (`config.toml`)
- Portable lookup: `<exe_dir>\config.toml` → repo root `config.toml` → `%APPDATA%\LaunchDeck\config.toml`.
- Supports environment variable expansion (`%LOCALAPPDATA%`, `%PROGRAMFILES%`, `%PROGRAMFILES(X86)%`, `%APPDATA%`, `%USERPROFILE%`).
- Item kinds: `app`, `cli` (opens in Windows Terminal / PowerShell / cmd), `uwp` (`shell:AppsFolder\...`), `url`, and `system` (`builtin:explorer`, `builtin:terminal`, `builtin:settings`, `builtin:taskmgr`, `builtin:control`, `builtin:lock`).
- Right-click any tile to **Launch**, **Pin/Unpin**, **Run as Administrator**, **Open File Location**, or **Copy Launch Command**.
- Note: pinning a tile or switching edge button settings rewrites `config.toml` cleanly via TOML serialization.

## Build
```powershell
cargo build --release
```
Output: `target\release\launchdeck.exe` (keep `config.toml` beside the exe for portable mode, or let it auto-create `%APPDATA%\LaunchDeck\config.toml`).
Pass `--hidden` on startup to launch silently into the tray and edge button without opening the panel immediately.
