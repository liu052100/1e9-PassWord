#!/bin/sh
set -eu

if [ "$(id -u)" -ne 0 ] || [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
    echo "Usage: sudo $0 /path/to/pw-server" >&2
    exit 1
fi
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
data=/var/lib/1e9pw
getent group pwvault >/dev/null || groupadd --system pwvault
if ! id -u pwvault >/dev/null 2>&1; then
    useradd --system --gid pwvault --home-dir "$data" --no-create-home --shell /usr/sbin/nologin pwvault
fi
if [ "$(id -u pwvault)" = 0 ] || [ "$(id -gn pwvault)" != pwvault ]; then
    echo "Unexpected pwvault account, check before installing" >&2
    exit 1
fi

install -d -o pwvault -g pwvault -m 0700 "$data" "$data/blobs"
install -d /usr/local/bin
tmp=$(mktemp /usr/local/bin/.pw-server.XXXXXXXX)
trap 'rm -f -- "$tmp"' EXIT
install -o root -g root -m 0755 -- "$1" "$tmp"
mv -fT -- "$tmp" /usr/local/bin/pw-server
install -o root -g root -m 0644 "$here/pw-server.service" /etc/systemd/system/pw-server.service
systemctl daemon-reload
systemctl enable pw-server.service
systemctl restart pw-server.service
