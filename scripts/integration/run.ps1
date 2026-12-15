#requires -Version 7.4
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Push-Location "$PSScriptRoot/../.."
try {
    if (Get-Process -Name 1e9-password-desktop -ErrorAction SilentlyContinue) {
        throw '已存在桌面实例，无法保证使用临时管道'
    }
    $env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $cargo = Join-Path $HOME '.cargo/bin/cargo.exe'
    npm ci --prefer-offline --no-audit --no-fund
    npm run build:desktop
    & $cargo build --locked -p pw-cli -p pw-desktop --features pw-desktop/custom-protocol
    & $cargo build --locked -p pw-cli --example integration_mcp
    python -B -X utf8 -u scripts/integration/check.py | Tee-Object -FilePath target/windows.log
} finally {
    Pop-Location
}
