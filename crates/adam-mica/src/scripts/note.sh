# note.sh <note> <temporary file>: writes down where a temporary file is about to be.
mkdir -p "${1%/*}" && printf '%s' "$2" >"$1" && sync "$1" "${1%/*}"
