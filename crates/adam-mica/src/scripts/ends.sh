# ends <command folder> <bytes of output> <most head> <most tail>: the head on stdout and the tail
# on stderr.
[ "$2" -gt 0 ] || exit 0
head -c "$(($2 < $3 ? $2 : $3))" "$1/out"
head -c "$2" "$1/out" | tail -c "$4" >&2
