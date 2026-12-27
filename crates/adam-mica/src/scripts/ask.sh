# ask <state folder> <mark> <command folder>: what became of a sending. Where nothing could have started it, makes sure
# that nothing ever will. Prints `not-started`, `running`, `unknown` or `end <status>`.
check_mark "$1" "$2"
d=$3
mkdir -p "$d" 2>/dev/null
if [ ! -e "$d/status" ]; then
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        sync "$d" "${d%/*}" && echo not-started || echo unknown
        exit 0
    fi
    if alive "$d" && [ ! -e "$d/status" ]; then
        echo running
        exit 0
    fi
fi
status=$(first "$d/status")
if [ -n "$status" ]; then
    printf 'end %s\n' "$status"
else
    echo unknown
fi
