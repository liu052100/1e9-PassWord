# 1e9-PassWord 开发规矩

动手前先读 `docs/需求与设计.md` 和你负责的那部分文档。需求以 `docs/` 为准，代码和文档不一致时先问，不要自己改需求。

## 红线

- **不读、不打印、不提交任何真实密钥或真实的 1Password 导出文件（`.1pux`）。** 开发和测试只用造出来的假数据。
- 日志、报错、测试快照里不出现密钥值。
- 加密只用 RustCrypto 系列成熟库，不自己发明算法；改 `crates/pw-core` 的加密部分必须另外请人审查。
- `pw-core` 不依赖任何桌面平台 API（以后移动端要复用）。
- 改 `pw-proto` 或 `docs/` 里的接口约定，要同时改文档，并说明影响了哪几路。

## 做法

- 先写测试再写实现；测试不通过不算完成。
- 测试里的时间和随机数要能注入。
- Rust 代码要能在 Windows 和 Linux 上编译、测试。
- 跑 Rust 测试用 `pwsh -File scripts/test.ps1`（Linux：`bash scripts/test.sh`），不要直接 `cargo test`：装了 IP-guard 的 Windows 电脑上直接 `cargo test` 会偶发 `0xC0000374` 崩溃，这不是代码问题。原因见 `docs/安装与使用.md`「跑测试」。
