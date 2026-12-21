# Install LaunchDeck on another PC

The transfer folder holds:

| File | What it is |
|---|---|
| `launchdeck.exe`, `config.default.toml`, `install.ps1` | Ready-to-install program |
| `launchdeck-history.bundle` | The whole git history and source, in one file |
| `INSTALL.md` | This guide |

## Needs

- Windows 10 or 11, 64-bit.
- Microsoft Visual C++ Redistributable, x64 (most PCs have it; install it if Windows reports `VCRUNTIME140.dll` missing).

## Install

Open PowerShell in the transfer folder and run:

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

It copies the program to `%LOCALAPPDATA%\Programs\LaunchDeck`, sets the time zone from the PC, and starts it. An existing `config.toml` there is replaced and kept as `config.toml.bak`. To start with Windows, right-click the tray icon and choose that option.

If Windows blocks the program, Smart App Control is on: the exe is not signed. Do not copy it around the block. Whether to change that setting, or to sign the program, is the owner's decision.

## What appears on that PC

- **Tiles:** only the common programs and tools that PC has installed (`hide_missing = true`). Pages with nothing to show are left out.
- **All Apps:** every Start Menu program on that PC, including ones with no tile. Search finds them too.
- **Limits:** only tools that have been used on that PC.
- After installing something new, press the reload button in the panel.

Nothing from the first PC comes along: no projects, remote desktops, web app shortcuts or extra accounts. Add your own with the sliders button (`config.toml`), then Reload.

## After installing

1. Sign in to Claude Code, Codex and so on as usual. No logins or limit readings are in the transfer folder.
2. Click **Check limits now** on the Limits page.

## Restore the source

```powershell
git clone .\launchdeck-history.bundle launchdeck
```

Building needs Rust (MSVC toolchain) and the Visual Studio C++ build tools. In a fresh clone run `cargo build --release` (it downloads the crates once).

## Privacy

The history file holds the first PC's own `config.toml`, with the user name, local folder paths and private network addresses. Do not give the bundle to other people. The three install files carry no projects or addresses; `launchdeck.exe` does contain the first PC's Windows user name in its internal build paths.
