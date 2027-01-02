# core-mark <state folder> <mark> [<core mark>]: writes down the core's mark of what this memory
# holds, where one is given, and prints the one that is written down.
check_mark "$1" "$2"
if [ -n "${3-}" ]; then
    new=$(mktemp "$1/core-mark.XXXXXX") && printf '%s\n' "$3" >"$new" &&
        mv -fT -- "$new" "$1/core-mark" && sync "$1/core-mark" "$1" || exit 1
fi
first "$1/core-mark"
