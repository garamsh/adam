# erase <state folder> <mark> <key prefix> ["<name> <number> <start time> <boot id>"]...: ends and removes all there is
# of the actions whose key begins so, also of a start that comes later. The items are the groups that the
# connection knows of, which need no file. An empty prefix is all of one core's memory: its mark goes first,
# and no start that carries it runs after that. Prints `erased`, or `left <what>...` where something may
# still run.
check_mark "$1" "$2"
state=$1 root=$1/commands writes=$1/writes prefix=$3
shift 3
own_folder "$root" && own_folder "$writes" && mkdir -p "$root" || exit 1
if [ -n "$prefix" ]; then
    ln -sfT erased "$root/erased.$prefix" && sync "$root" || exit 1
else
    rm -f -- "$state/core-mark" && sync "$state" || exit 1
fi

# end_group: sends a KILL to what runs of the command folder `d` and returns whether something may run.
end_group() {
    group_runs "$d"
    case $? in
    0) kill -s KILL -- "-$pgid" 2>/dev/null ;;
    1) return 1 ;;
    esac
}

# end_supervisor: the same for its supervisor, with those that it reads the output with.
end_supervisor() {
    alive "$d" || return 1
    case $(sed 's/.*) //' "/proc/$pid/stat" 2>/dev/null) in "" | [ZXx]*) return 1 ;; esac
    kill -s KILL -- "-$pid" 2>/dev/null
}

# `rest` is what may still run or be there: `left` is a name of group_runs.
until=$(($(date +%s) + 5))
own=$(sed 's/.*) //' "/proc/$$/stat" | cut -d' ' -f3)
# end_named: sends a KILL to what carries the name of a command.
end_named() {
    for environ in $(grep -lzF -- "ADAM_COMMAND=$root/" /proc/[0-9]*/environ 2>/dev/null); do
        group=$(sed 's/.*) //' "${environ%/environ}/stat" 2>/dev/null | cut -d' ' -f3)
        case $group in "" | 0 | 1 | *[!0-9]* | "$own") continue ;; esac
        kill -s KILL -- "-$group" 2>/dev/null
        rest="$rest process-group-$group"
    done
}
# It takes two looks in a row that find nothing.
looks=0
while :; do
    rest=
    [ -n "$prefix" ] || end_named
    for item; do
        read -r name pgid began booted <<END
$item
END
        d=$root/$name
        ! end_group || rest="$rest $name"
    done
    for d in "$root/$prefix"*; do
        is_record "${d##*/}" || continue
        if [ -d "$d" ] && [ ! -L "$d" ]; then
            # Before its group is read: one that writes its group after that finds no script to run.
            rm -rf -- "$d/script" "$d"/env.*
            read -r pgid began booted <<END
$(first "$d/pgid")
END
            if end_group; then
                # Which its group is stays written, so that the next one finds it.
                rm -rf -- "$d/out"
                rest="$rest ${d##*/}"
                continue
            fi
            ! end_supervisor || { rest="$rest ${d##*/}" && continue; }
        fi
        [ ! -e "$d" ] && [ ! -L "$d" ] || rm -rf -- "$d" 2>/dev/null || rest="$rest ${d##*/}"
    done
    if [ -z "$rest" ]; then
        looks=$((looks + 1))
        [ "$looks" -lt 2 ] || break
    else
        looks=0
        [ "$(date +%s)" -lt "$until" ] || break
    fi
    sleep 0.02
done
# The marks of forgotten conversations are of the memory too.
if [ -z "$prefix" ]; then
    for mark in "$root"/erased.*; do
        [ ! -L "$mark" ] || ! is_prefix "${mark##*/erased.}" || rm -f -- "$mark"
    done
fi
for note in "$writes/$prefix"*; do
    [ -e "$note" ] || [ -L "$note" ] || continue
    is_note "${note##*/}" || continue
    path=$(bytes "$note" 0 4096)
    # Only what a write of this key makes, whatever the note says.
    case $path in /.adam-"${note##*/}".tmp | /*/.adam-"${note##*/}".tmp) rm -f -- "$path" ;; esac
    rm -rf -- "$note"
done
sync "$root" "$writes" 2>/dev/null
[ -z "$rest" ] && echo erased || echo "left$rest"
