#!/bin/sh
# dpkg runs it after an install or an upgrade, and again when bubblewrap or the system's own profile for it
# changed (docs/architecture/adr/0020).
set -eu

own=/usr/libexec/adam/bwrap
profile=/etc/apparmor.d/adam-bwrap

# Whether AppArmor keeps programs that it does not know from making a box.
limited() {
	[ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null)" = 1 ] &&
		command -v aa-enabled >/dev/null && aa-enabled --quiet
}

# Whether the system's bubblewrap makes a box for a person who is not root.
works() {
	runuser -u nobody -- /usr/bin/bwrap --unshare-user --unshare-net --disable-userns --cap-drop ALL \
		--ro-bind / / /usr/bin/true 2>/dev/null
}

if limited; then
	if works; then needed=no; else needed=yes; fi
elif [ -e "$own" ]; then
	# The limit may be off for a while only, as when LXD runs, so what is there stays and is renewed.
	needed=yes
else
	needed=no
fi

if [ "$needed" = yes ] && [ -x /usr/bin/bwrap ]; then
	# A copy and no link, which AppArmor would follow. The mode leaves out a setuid bit.
	install --mode 755 /usr/bin/bwrap "$own.new"
	mv --force "$own.new" "$own"
	install --mode 644 /usr/share/adam/apparmor/adam-bwrap "$profile"
	if command -v aa-enabled >/dev/null && aa-enabled --quiet; then
		apparmor_parser --replace --write-cache "$profile" ||
			echo "adam: AppArmor does not take $profile, so Adam cannot make boxes" >&2
	fi
else
	/bin/sh /usr/share/adam/apparmor/remove.sh
fi
