#!/bin/sh
# dpkg runs it before a removal and before an upgrade, which keeps all.
set -eu

if [ "${1:-}" = remove ]; then
	/bin/sh /usr/share/adam/apparmor/remove.sh
fi
