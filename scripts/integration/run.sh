#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/target"
export TMPDIR="${XDG_RUNTIME_DIR:?请在普通用户的图形会话中运行}"
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}
for tool in node npm python3 cargo git ssh ssh-keygen ssh-add xvfb-run Xvfb xclip zenity WebKitWebDriver; do
    command -v "$tool" >/dev/null || { echo "缺少 $tool"; exit 1; }
done
test -x /usr/sbin/sshd
npm ci --prefer-offline --no-audit --no-fund
npm run build
cargo build --locked -p pw-cli -p pw-server -p pw-desktop --features pw-desktop/custom-protocol
cargo build --locked -p pw-cli --example integration_mcp
export CHROME_PATH="$(node -p "require('playwright').chromium.executablePath()")"
test -x "$CHROME_PATH" || { echo '请先安装 Playwright Chromium'; exit 1; }
result=0
env -u WAYLAND_DISPLAY xvfb-run -a python3 -Bu scripts/integration/check.py | tee target/linux.log || result=1
python3 -Bu scripts/integration/desktop.py | tee target/desktop.log || result=1
exit "$result"
