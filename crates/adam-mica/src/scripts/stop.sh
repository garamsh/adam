# stop <cancel|halt> <commands folder> [<name>]: without a name, every command there. Prints one
# word for each: `never` (it will not start), `ended`, or `signalled`.
why=$1 root=$2
one() {
    d=$1
    mkdir -p "$d" 2>/dev/null
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        sync "$d" "${d%/*}"
        echo never
        return
    fi
    [ ! -e "$d/status" ] || { echo ended; return; }
    # The first reason stays. A command that is not there yet reads it before it starts.
    (set -C && echo "$why" >"$d/stop") 2>/dev/null
    sync "$d"
    if alive "$d" && read -r pgid <"$d/pgid" 2>/dev/null; then
        kill -s TERM -- "-$pgid" 2>/dev/null
        setsid -f sh -c 'sleep 10; kill -s KILL -- "-$1"' sh "$pgid" </dev/null >/dev/null 2>&1
    fi
    echo signalled
}
if [ $# -gt 2 ]; then
    one "$root/$3"
else
    for d in "$root"/*; do
        [ ! -d "$d" ] || one "$d"
    done
fi
