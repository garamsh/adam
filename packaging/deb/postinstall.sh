#!/bin/sh
# dpkg runs it after an install or an upgrade, and again when bubblewrap or the system's own profile for it
# changed (docs/architecture/adr/0020).
set -eu

own=/usr/libexec/adam/bwrap
profile=/etc/apparmor.d/adam-bwrap

# Whether AppArmor keeps the system's bubblewrap from making a box for a person who is not root.
refused() {
	[ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null)" = 1 ] &&
		command -v aa-enabled >/dev/null && aa-enabled --quiet &&
		! runuser -u nobody -- /usr/bin/bwrap --unshare-user --unshare-net --disable-userns --cap-drop ALL \
			--ro-bind / / /usr/bin/true 2>/dev/null
}

if [ -x /usr/bin/bwrap ] && refused; then
	# A copy and no link, which AppArmor would follow. The mode leaves out a setuid bit.
	install --mode 755 /usr/bin/bwrap "$own.new"
	mv --force "$own.new" "$own"
	install --mode 644 /usr/share/adam/apparmor/adam-bwrap "$profile"
	apparmor_parser --replace --write-cache "$profile" ||
		echo "adam: AppArmor does not take $profile, so Adam cannot make boxes" >&2
else
	/bin/sh /usr/share/adam/apparmor/remove.sh
fi
