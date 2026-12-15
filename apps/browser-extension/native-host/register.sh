#!/usr/bin/env bash
# 为 Linux 当前用户下的 Google Chrome、Chromium 与 Microsoft Edge 注册 uno.1e9.pw 原生消息主机。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PW_BIN="${1:-$(command -v pw || true)}"

if [[ -z "${PW_BIN}" || ! -x "${PW_BIN}" ]]; then
  echo "错误：未找到可执行的 pw，用法：$0 [/path/to/pw]" >&2
  exit 1
fi

PW_BIN="$(readlink -f "${PW_BIN}")"
HOST_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/1e9pw/native-host"
mkdir -p "${HOST_DIR}"
chmod 700 "${XDG_DATA_HOME:-$HOME/.local/share}/1e9pw"

LAUNCHER="${HOST_DIR}/pw-native-host.sh"
cat > "${LAUNCHER}" <<EOF
#!/usr/bin/env bash
exec "${PW_BIN}" native-host "\$@"
EOF
chmod 700 "${LAUNCHER}"

TEMPLATE="${SCRIPT_DIR}/uno.1e9.pw.json.template"
RENDERED="${HOST_DIR}/uno.1e9.pw.json"
sed "s|__PW_NATIVE_HOST_PATH__|${LAUNCHER}|g" "${TEMPLATE}" > "${RENDERED}"

TARGET_DIRS=(
  "$HOME/.config/google-chrome/NativeMessagingHosts"
  "$HOME/.config/chromium/NativeMessagingHosts"
  "$HOME/.config/microsoft-edge/NativeMessagingHosts"
)

for dir in "${TARGET_DIRS[@]}"; do
  mkdir -p "${dir}"
  cp "${RENDERED}" "${dir}/uno.1e9.pw.json"
  echo "已写入: ${dir}/uno.1e9.pw.json -> ${LAUNCHER}"
done
