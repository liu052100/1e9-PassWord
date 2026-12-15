#requires -Version 7.4
# 跑全部 Rust 测试：cargo-nextest（每个测试单独一个进程）+ 文档测试。
#
# 为什么不直接 cargo test：装了 IP-guard 的 Windows 电脑上，它注入进程的 DLL 在多个线程
# 同时建目录时会弄坏内存，测试程序偶尔以 0xC0000374 崩溃。nextest 让每个测试各占一个进程，
# 就碰不上了。详见 docs/安装与使用.md「跑测试」。
#
# 用法：
#   pwsh -File scripts/test.ps1                     # 全部测试 + 文档测试
#   pwsh -File scripts/test.ps1 -p pw-cli           # 额外参数原样交给 nextest，此时不跑文档测试
#   pwsh -File scripts/test.ps1 -p pw-cli --test mcp
$ErrorActionPreference = 'Stop'
Push-Location "$PSScriptRoot/.."
try {
    cargo nextest --version *> $null
    if ($LASTEXITCODE -ne 0) {
        Write-Host '没有找到 cargo-nextest，请先安装（编译几分钟）：' -ForegroundColor Yellow
        Write-Host '    cargo install cargo-nextest --locked'
        exit 1
    }

    $failed = $false
    if ($args.Count -eq 0) {
        cargo nextest run --workspace --no-fail-fast
        if ($LASTEXITCODE -ne 0) { $failed = $true }
        # nextest 不跑文档里的示例代码，单独跑
        cargo test --workspace --doc
        if ($LASTEXITCODE -ne 0) { $failed = $true }
    } else {
        cargo nextest run --no-fail-fast @args
        if ($LASTEXITCODE -ne 0) { $failed = $true }
    }
    if ($failed) { exit 1 }
} finally {
    Pop-Location
}
