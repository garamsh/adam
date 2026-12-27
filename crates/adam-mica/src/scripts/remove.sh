# remove.sh <path> <hex digest> <folder or empty>: removes the file only while it has the digest, and
# only where it is in the folder. Prints one word.
if [ ! -e "$1" ] && [ ! -L "$1" ]; then
    # A name in a folder that cannot be entered reads as absent. The nearest part that can be seen
    # tells the two apart.
    p=${1%/*}
    while [ -n "$p" ] && [ ! -e "$p" ]; do p=${p%/*}; done
    if [ -d "${p:-/}" ] && [ ! -x "${p:-/}" ]; then echo right; else echo gone; fi
    exit 0
fi
[ -f "$1" ] || { echo type; exit 0; }
if [ -n "$3" ]; then
    # Held by being in it: a folder above swapped for a link from here on leads nowhere else.
    of=$(cd -P -- "$3" && pwd -P) || exit 1
    cd -P -- "${1%/*}/" 2>/dev/null || { echo right; exit 0; }
    case $(pwd -P)/ in "${of%/}"/*) ;; *) echo right && exit 0 ;; esac
    set -- "./${1##*/}" "$2"
    [ ! -L "$1" ] || { echo right; exit 0; }
fi
[ -r "$1" ] || { echo right; exit 0; }
have=$(sha256sum <"$1") || exit 1
have=${have%% *}
[ "$have" = "$2" ] || { echo "other $have"; exit 0; }
# A command that writes the file between the line above and this one loses its write: POSIX has no
# removal that compares first.
rm -f -- "$1" 2>/dev/null || { echo right; exit 0; }
echo removed
