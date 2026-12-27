# remove.sh <path> <hex digest>: removes the file only while it has the digest. Prints one word.
[ -e "$1" ] || [ -L "$1" ] || { echo gone; exit 0; }
[ -f "$1" ] || { echo type; exit 0; }
[ -r "$1" ] || { echo right; exit 0; }
have=$(sha256sum <"$1") || exit 1
have=${have%% *}
[ "$have" = "$2" ] || { echo "other $have"; exit 0; }
rm -f -- "$1" 2>/dev/null || { echo right; exit 0; }
echo removed
