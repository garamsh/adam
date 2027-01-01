# erase <state folder> <mark> <key prefix> ["<name> <number> <start time> <boot id>"]...: ends and removes all there is
# of the actions whose key begins so, also of a start that comes later. The items are the groups that the
# connection knows of, which need no file. Prints `erased`, or `left` where something may still run.
check_mark "$1" "$2"
root=$1/commands writes=$1/writes prefix=$3
shift 3
# A start that makes its folder after this one looked finds the mark.
mkdir -p "$root" && ln -sfT erased "$root/erased.$prefix" && sync "$root" || exit 1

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
while :; do
    rest=
    for item; do
        read -r name pgid began booted <<END
$item
END
        d=$root/$name
        ! end_group || rest=1
    done
    for d in "$root/$prefix"*; do
        if [ -d "$d" ] && [ ! -L "$d" ]; then
            # Before its group is read: one that writes its group after that finds no script to run.
            rm -rf -- "$d/script" "$d"/env.*
            read -r pgid began booted <<END
$(first "$d/pgid")
END
            if end_group; then
                # Which its group is stays written, so that the next one finds it.
                rm -rf -- "$d/out"
                rest=1
                continue
            fi
            ! end_supervisor || { rest=1 && continue; }
        fi
        [ ! -e "$d" ] && [ ! -L "$d" ] || rm -rf -- "$d" 2>/dev/null || rest=1
    done
    [ -n "$rest" ] && [ "$(date +%s)" -lt "$until" ] || break
    sleep 0.02
done
for note in "$writes/$prefix"*; do
    [ -e "$note" ] || [ -L "$note" ] || continue
    path=$(bytes "$note" 0 4096)
    # Only what a write of this key makes, whatever the note says.
    case $path in /.adam-"${note##*/}".tmp | /*/.adam-"${note##*/}".tmp) rm -f -- "$path" ;; esac
    rm -rf -- "$note"
done
sync "$root" "$writes" 2>/dev/null
[ -z "$rest" ] && echo erased || echo left
