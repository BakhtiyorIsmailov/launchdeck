# Installs LaunchDeck for the current user from the folder this script is in.
param(
    [string]$Destination = (Join-Path $env:LOCALAPPDATA 'Programs\LaunchDeck'),
    [switch]$NoStart
)
$ErrorActionPreference = 'Stop'

foreach ($name in 'launchdeck.exe', 'config.default.toml') {
    if (-not (Test-Path (Join-Path $PSScriptRoot $name))) { throw "Missing $name next to install.ps1" }
}
if (Get-Process launchdeck -ErrorAction SilentlyContinue) {
    throw 'LaunchDeck is running. Exit it from the tray icon, then run this again.'
}

New-Item -ItemType Directory -Force $Destination | Out-Null
$config = Join-Path $Destination 'config.toml'
if (Test-Path $config) { Copy-Item $config "$config.bak" -Force }

# The config lists only common apps; LaunchDeck shows the ones this PC has.
$offset = [TimeZoneInfo]::Local.BaseUtcOffset.TotalHours.ToString('0.0#', [Globalization.CultureInfo]::InvariantCulture)
$text = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'config.default.toml'))
$text = $text -replace 'utc_offset_hours = [-\d.]+', "utc_offset_hours = $offset"
[IO.File]::WriteAllText($config, $text)

Copy-Item (Join-Path $PSScriptRoot 'launchdeck.exe') $Destination -Force
Write-Host "Installed to $Destination"
if (-not $NoStart) { Start-Process (Join-Path $Destination 'launchdeck.exe') -WorkingDirectory $Destination }
