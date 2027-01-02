# ends <command folder> <bytes of output> <most head> <most tail>: the head on stdout and the tail
# on stderr.
[ "$2" -gt 0 ] || exit 0
bytes "$1/out" 0 "$(($2 < $3 ? $2 : $3))" || exit 1
bytes "$1/out" "$(($2 > $4 ? $2 - $4 : 0))" "$(($2 < $4 ? $2 : $4))" >&2 || exit 1
