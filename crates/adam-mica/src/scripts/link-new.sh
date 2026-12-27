# link-new.sh <temporary file> <path> <note> <folder or empty>: gives a new file its name, which
# fails when the name exists, also as a folder. Both are in one folder. Prints one word.
if [ -n "$4" ]; then
    # Held by being in it: a folder above swapped for a link from here on leads nowhere else.
    of=$(cd -P -- "$4" && pwd -P) || exit 1
    cd -P -- "${2%/*}/" || exit 1
    set -- "./${1##*/}" "./${2##*/}" "$3"
    case $(pwd -P)/ in
    "${of%/}"/*) ;;
    *)
        rm -f -- "$1" "$3"
        echo outside
        exit 0
        ;;
    esac
fi
if ln -T -- "$1" "$2" 2>/dev/null; then
    said=linked
elif [ -L "$2" ]; then
    said=link
elif [ -d "$2" ]; then
    said=type
elif [ -f "$2" ]; then
    have=$(sha256sum <"$2") || exit 1
    said="exists ${have%% *}"
elif [ -e "$2" ]; then
    said=type
else
    exit 1
fi
rm -f -- "$1" "$3"
case $2 in */*) sync "${2%/*}/" 2>/dev/null ;; *) sync . 2>/dev/null ;; esac
echo "$said"
