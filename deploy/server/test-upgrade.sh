#!/bin/sh
set -eu

# Run only against a temporary installation and fake systemctl/curl.
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
sed -e "s|/usr/local/bin|$dir|g" -e 's/-o root -g root //' \
    -e 's/timeout 60 /timeout 2 /' "$(dirname "$0")/upgrade.sh" > "$dir/upgrade"
cd "$dir"
export PATH="$dir:$PATH"
printf '#!/bin/sh\necho 0\n' > id
printf '#!/bin/sh\necho "$1" >> calls\n' > systemctl
printf '#!/bin/sh\necho 200\n' > curl
printf '#!/bin/sh\n[ "$1" = --version ]\n' > new
chmod +x id systemctl curl new
echo old > pw-server
if sh upgrade pw-server || [ -f calls ]; then exit 1; fi
printf '#!/bin/sh\nexit 1\n' > bad
chmod +x bad
if sh upgrade ./bad || [ -f calls ]; then exit 1; fi
sh upgrade ./new
cmp new pw-server
grep -qx old pw-server.bak-*
test "$(cat calls)" = "$(printf 'stop\nstart')"
printf '#!/bin/sh\necho 503\n' > curl
printf '#!/bin/sh\nexit 0\n' > bad
if sh upgrade ./bad; then exit 1; fi
cmp new pw-server
test "$(tail -1 calls)" = restart
