$ErrorActionPreference = "Stop"
$Root = Resolve-Path "$PSScriptRoot\..\.."

Write-Host "[1/3] Building Lite Web frontend..."
Push-Location "$Root\apps\web"
npm ci --no-audit --no-fund
npm run build
Pop-Location

Write-Host "[2/3] Building Windows release binaries (prismlink-host.exe + prismlink-client.exe)..."
Push-Location $Root
cargo build --release --bin prismlink-host --bin prismlink-client

Write-Host "[3/3] Packaging MSI installer via WiX Toolset v4..."
wix build packaging\windows\prismlink.wxs -o target\release\PrismLink-0.1.0-x64.msi
Pop-Location
Write-Host "Created target\release\PrismLink-0.1.0-x64.msi"
