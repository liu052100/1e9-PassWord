#!/bin/sh
set -eu

if [ "$(id -u)" -ne 0 ] || [ "$#" -ne 1 ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    echo "Usage: sudo $0 /path/to/pw-server" >&2
    exit 1
fi
bin=/usr/local/bin/pw-server
tmp=$(mktemp /usr/local/bin/.pw-server.XXXXXXXX)
trap 'rm -f -- "$tmp"' EXIT
install -o root -g root -m 0755 -- "$1" "$tmp"
"$tmp" --version
backup="$bin.bak-$(date -u +%Y%m%dT%H%M%S%NZ)"
cp -p -- "$bin" "$backup"
echo "Backup: $backup"

rollback() {
    echo "Upgrade failed, restoring $backup" >&2
    cp -p -- "$backup" "$tmp"
    mv -fT -- "$tmp" "$bin"
    systemctl restart pw-server.service
    exit 1
}

systemctl stop pw-server.service
trap rollback HUP INT TERM
mv -fT -- "$tmp" "$bin" || rollback
systemctl start pw-server.service || rollback
timeout 60 sh -c '
    until code=$(curl --noproxy "*" -s --max-time 2 -o /dev/null -w "%{http_code}" http://127.0.0.1:8787/v1/health) && [ "$code" = 200 ]; do
        sleep 1
    done
' || rollback
trap - HUP INT TERM
echo "pw-server is healthy"
