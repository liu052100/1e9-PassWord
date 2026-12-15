#requires -Version 7.4
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Push-Location "$PSScriptRoot/.."
$originalTarget = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
    New-Item -ItemType Directory -Force dist | Out-Null
    & ./deploy/windows/integration.ps1 -Mode SelfTest
    npm ci --no-audit --no-fund
    npm run build:extension
    $extension = 'apps/browser-extension/dist'
    if (!(Test-Path "$extension/manifest.json")) { throw 'Missing extension manifest' }
    Compress-Archive -Path "$extension/*" -DestinationPath dist/browser-extension.zip -Force
    $template = Get-Content -Raw apps/browser-extension/native-host/uno.1e9.pw.json.template
    $template.Replace('__PW_NATIVE_HOST_PATH__', 'pw.exe') | Set-Content -Encoding utf8NoBOM dist/uno.1e9.pw.json
    cargo build --locked --release -p pw-cli
    npm run tauri --workspace=apps/desktop -- build --bundles nsis --config src-tauri/release-windows.json
    $version = (Get-Content -Raw apps/desktop/src-tauri/tauri.conf.json | ConvertFrom-Json).version
    Copy-Item -LiteralPath "target/release/bundle/nsis/1e9-PassWord_${version}_x64-setup.exe" -Destination dist -PassThru
} finally {
    $env:CARGO_TARGET_DIR = $originalTarget
    Pop-Location
}
