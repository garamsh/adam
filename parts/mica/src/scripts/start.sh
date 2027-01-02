# start <state folder> <mark> <core mark or empty> <command folder> <supervisor> <working folder> <most output> <shell>
# <script> [name=value]...
# A script's `pkill -f` must not end this between the folder and the supervisor.
trap '' TERM INT HUP
check_mark "$1" "$2"
state=$1 core=$3 d=$4 supervisor=$5 folder=$6 max=$7 shell=$8 script=$9
shift 9
own_folder "${d%/*}"
mkdir -p "${d%/*}" 2>/dev/null
if ! mkdir "$d" 2>/dev/null; then
    if [ -d "$d" ]; then echo exists; else echo noroom; fi
    exit 0
fi
# Its conversation may have been forgotten before it came.
for mark in "${d%/*}"/erased.*; do
    case ${d##*/} in
    "${mark##*/erased.}"*) rm -rf -- "$d" && echo exists && exit 0 ;;
    esac
done
# The command's text goes to files: a supervisor that held it in its own arguments would be ended
# by the `pkill -f` a script aims at its own processes.
(
    umask 077
    printf '%s' "$script" >"$d/script" || exit 1
    n=0
    for variable; do
        n=$((n + 1))
        printf '%s' "$variable" >"$d/env.$n" || exit 1
    done
) || { rm -f "$d/script" "$d"/env.*; echo noroom; exit 0; }
sync "$d" "${d%/*}"
# The core's mark has to be the one it was sent under, looked at after the folder is there.
if [ -n "$core" ] && [ "$(first "$state/core-mark")" != "$core" ]; then
    rm -rf -- "$d"
    echo forgotten
    exit 0
fi
setsid -f sh -c "$supervisor" adam-supervisor "$d" "$folder" "$max" "$shell" \
    </dev/null >/dev/null 2>&1
# The command waits for `go`, so that its group is read before it can remove anything.
n=0
while [ -d "$d" ] && [ ! -e "$d/pgid" ] && [ ! -e "$d/status" ] && [ "$n" -lt 250 ]; do
    sleep 0.02
    n=$((n + 1))
done
group=$(first "$d/pgid")
ln -sT go "$d/go" 2>/dev/null
echo "started $group"
