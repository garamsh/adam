# stop <cancel|halt> <state folder> <mark> <name>...: prints one word for each name: `never` (it will
# not start), `ended`, `signalled`, or `unseen` (nothing is left to signal and no end was written).
why=$1 root=$2/commands
check_mark "$2" "$3"
shift 3
for name; do
    d=$root/$name
    mkdir -p "$d" 2>/dev/null
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        echo never
    elif [ -e "$d/status" ]; then
        echo ended
    else
        # The first reason stays. A command that is not there yet reads it before it starts.
        (set -C && echo "$why" >"$d/stop") 2>/dev/null
        if running "$d"; then
            kill -s TERM -- "-$pgid" 2>/dev/null
            setsid -f sh -c 'sleep 10; kill -s KILL -- "-$1"' sh "$pgid" </dev/null >/dev/null 2>&1
            echo signalled
        elif alive "$d" && [ ! -e "$d/pgid" ]; then
            echo signalled
        elif [ -e "$d/status" ]; then
            echo ended
        else
            echo unseen
        fi
    fi
done
# After every signal, so that no command waits for the disk.
sync -f "$root" 2>/dev/null || sync
