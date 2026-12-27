# follow <command folder> <offset>: the output from the offset on stdout, and on stderr a line for
# each of: `running`, `.` while nothing happens, `end <status>`, `never`, `gone`.
d=$1 sent=$2
running= turns=0
while :; do
    if [ -z "$running" ] && [ "$(readlink "$d/start")" = supervisor ]; then
        echo running >&2
        running=1
    fi
    [ "$(readlink "$d/start")" != connection ] || { echo never >&2; exit 0; }
    # Looked at before the status: a supervisor writes it and then ends.
    lost=
    if [ -e "$d/supervisor" ]; then alive "$d" || lost=1; fi
    status=
    [ ! -e "$d/status" ] || read -r status <"$d/status"
    if [ -n "$status" ]; then
        set -- $status
        limit=0
        case $1 in exit | signal) limit=$3 ;; esac
    else
        limit=$(stat -c %s "$d/out" 2>/dev/null || echo 0)
    fi
    if [ "$limit" -gt "$sent" ]; then
        tail -c "+$((sent + 1))" "$d/out" | head -c "$((limit - sent))"
        sent=$limit
    fi
    [ -z "$status" ] || { echo "end $status" >&2; exit 0; }
    turns=$((turns + 1))
    # A supervisor that has not said who it is after 20 s is not coming.
    [ -e "$d/supervisor" ] || [ "$turns" -lt 100 ] || lost=1
    [ -z "$lost" ] || { echo gone >&2; exit 0; }
    [ $((turns % 25)) -ne 0 ] || echo . >&2
    sleep 0.2
done
