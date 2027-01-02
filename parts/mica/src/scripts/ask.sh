# ask <state folder> <mark> <command folder>: what became of a sending. Where nothing could have started it, makes sure
# that nothing ever will. Prints `not-started`,
# `not-started absent` where there was no folder, `running <group>`, `unknown` or `end <status>`.
check_mark "$1" "$2"
d=$3
if [ ! -e "$d/pgid" ] && [ ! -e "$d/status" ] && named "$d"; then
    echo "running $pgid $began $booted"
    exit 0
fi
absent=
[ -d "$d" ] || absent=' absent'
mkdir -p "$d" 2>/dev/null
if [ ! -e "$d/status" ]; then
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        sync "$d" "${d%/*}" && echo "not-started$absent" || echo unknown
        exit 0
    fi
    if alive "$d" && [ ! -e "$d/status" ]; then
        echo "running $(first "$d/pgid")"
        exit 0
    fi
fi
status=$(first "$d/status")
if [ -n "$status" ]; then
    printf 'end %s\n' "$status"
else
    echo unknown
fi
