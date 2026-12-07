$ErrorActionPreference = "Stop"

# Build Windows NSIS (.exe) installer for LocalConnect
$RootDir = Split-Path -Parent $PSScriptRoot
Set-Location $RootDir

Write-Host "==> Building TypeScript frontend..."
npm run build

Write-Host "==> Building Windows NSIS (.exe) installer..."
npx.cmd tauri build --bundles nsis

Write-Host "==> Generated Windows installer artifacts:"
Get-ChildItem -Path "target\release\bundle\nsis" -Filter "*.exe" -ErrorAction SilentlyContinue | Select-Object FullName, Length
