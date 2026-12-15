#!/usr/bin/env bash
# 跑全部 Rust 测试：cargo-nextest（每个测试单独一个进程）+ 文档测试。
# 和 scripts/test.ps1 一致；为什么不直接 cargo test 见 docs/安装与使用.md「跑测试」。
#
# 用法：
#   bash scripts/test.sh                      # 全部测试 + 文档测试
#   bash scripts/test.sh -p pw-cli            # 额外参数原样交给 nextest，此时不跑文档测试
set -uo pipefail
cd "$(dirname "$0")/.."

if ! cargo nextest --version >/dev/null 2>&1; then
  echo '没有找到 cargo-nextest，请先安装（编译几分钟）：' >&2
  echo '    cargo install cargo-nextest --locked' >&2
  exit 1
fi

failed=0
if [ "$#" -eq 0 ]; then
  cargo nextest run --workspace --no-fail-fast || failed=1
  # nextest 不跑文档里的示例代码，单独跑
  cargo test --workspace --doc || failed=1
else
  cargo nextest run --no-fail-fast "$@" || failed=1
fi
exit "$failed"
