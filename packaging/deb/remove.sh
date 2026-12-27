#!/bin/sh
# Takes away what postinstall.sh put there.
set -eu

own=/usr/libexec/adam/bwrap
profile=/etc/apparmor.d/adam-bwrap

if [ -e "$profile" ]; then
	if command -v aa-enabled >/dev/null && aa-enabled --quiet; then
		apparmor_parser --remove "$profile" || true
	fi
	# AppArmor keeps what it made of the profile in a folder for each kernel.
	rm --force "$profile" /var/cache/apparmor/*/adam-bwrap
fi
rm --force "$own" "$own.new"
