# Install LaunchDeck

## Requirements
- Windows 10 (22H2+) or Windows 11, 64-bit.
- Microsoft Visual C++ Redistributable (x64) — already installed on most Windows PCs.

## Quick Install (from GitHub Release)
1. Download `launchdeck-v*-windows-x64.zip` from **[Releases](https://github.com/BakhtiyorIsmailov/launchdeck/releases)**.
2. Extract the archive and open PowerShell inside that folder.
3. Run:
```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

`install.ps1` copies `launchdeck.exe` to `%LOCALAPPDATA%\Programs\LaunchDeck`, generates `config.toml` from `config.default.toml` with your PC's UTC offset, and launches it. Any existing `config.toml` is backed up to `config.toml.bak`.

To launch automatically at login, right-click the **Dynamic Island** (or system tray icon) and check **Start with Windows**.

## Verify Checksum (Optional)
```powershell
Get-FileHash .\launchdeck.exe -Algorithm SHA256
```
Compare the output against `SHA256SUMS.txt` from the GitHub Release.

> **Note:** Release binaries are built publicly via GitHub Actions but are not code-signed. Windows SmartScreen or Smart App Control may prompt on first run. You can also build from source with `cargo build --release --locked`.

## What Appears After Installing
- **Tiles**: Only common apps actually installed on your PC (`hide_missing = true`). Pages with no installed apps are hidden automatically.
- **All Apps**: Live-scanned from your Windows Start Menu shortcuts.
- **Limits**: Local usage and limits for tools detected in your `%USERPROFILE%`. Click **Check limits now** (or right-click the Dynamic Island → **Refresh Limits**) to query CLI limits on demand.
- **Customize**: Open the **Settings** tab in the sidebar to toggle Clock, Media, Weather, Units, AI Limit LEDs, Theme, Pill/Notch style, Dots/Rings, Monitor, Clipboard History, RAM trim, and Store apps — or click the sliders icon to edit `config.toml` directly, then click **Reload**.
