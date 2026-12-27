# link-new.sh <temporary file> <path> <note>: gives a new file its name, which fails when the name
# exists, also as a folder. Prints one word.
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
sync "${2%/*}/" 2>/dev/null
echo "$said"
