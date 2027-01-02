# note.sh <note> <temporary file>: writes down where a temporary file is about to be.
own_folder "${1%/*}"
mkdir -p "${1%/*}" && new=$(mktemp "$1.XXXXXX") && printf '%s' "$2" >"$new" &&
    mv -fT -- "$new" "$1" && sync "$1" "${1%/*}"
