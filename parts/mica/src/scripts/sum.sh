# sum.sh <path>: prints the digest of the file there, or `unreadable` when this user cannot take it.
[ -f "$1" ] && [ ! -L "$1" ] && [ -r "$1" ] && have=$(sha256sum <"$1") || { echo unreadable; exit 0; }
echo "${have%% *}"
