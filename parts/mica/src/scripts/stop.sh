# stop <cancel|halt> <state folder> <mark> <item>... [/ <item>...]: tells each command to stop, each
# by itself, so that none waits for another; those after `/` only when the first ones are done. An
# item is `<name> unrun` where this connection asked for the start and knows of no run, `<name>
# group <number> <start time> <boot id>` where it knows the command's group, which goes before the
# files, and else `<name> any`. Prints `<word> <name>` for each, in no order: `never` (it will not
# start), `ended`, `signalled`, `unseen` (nothing is left to signal and no end was written),
# `stuck` (it may run and no signal reaches it) or `lost` (its folder is not there and nothing tells
# whether it runs). Where the mark is another it makes nothing, signals what runs under these names
# and prints `changed` as well: a command can write the mark, and process numbers are checked
# against this boot.
why=$1 root=$2/commands
now_mark=$(first "$2/mark")
other=
[ "$now_mark" = "$3" ] || other=1
shift 3

# The group gets no say between the signal and the reason: it is stopped while that is written. The
# KILL is set first, so that a group is not left stopped where this is cut off.
# The KILL looks again: the number may be that of another group by then. What was there now and still is
# counts too, also where it does not carry the name.
kill_later='
pgid=$1 began=$2 booted=$3
seen=$(members)
sleep 10
group_runs "$4"
case $? in
0) ;;
2) members | grep -qxF -- "$seen" || exit 0 ;;
*) exit 0 ;;
esac
kill -s KILL -- "-$pgid"'
signal() {
    setsid -f sh -c "$of_group$kill_later" sh "$pgid" "$began" "$booted" "$d" \
        </dev/null >/dev/null 2>&1
    kill -s STOP -- "-$pgid" 2>/dev/null
    ln -sT "$why" "$d/stop" 2>/dev/null
    kill -s TERM -- "-$pgid" 2>/dev/null
    kill -s CONT -- "-$pgid" 2>/dev/null
    echo "signalled $name"
}

one() {
    name=${1%% *} rest=${1#* }
    d=$root/$name
    case $rest in
    "group "*)
        # No file is needed: a command can remove them all.
        read -r pgid began booted <<END
${rest#group }
END
        group_runs "$d"
        left=$?
        if [ -e "$d/status" ] && ! alive "$d" && { [ "$why" = cancel ] || [ "$left" = 1 ]; }; then
            echo "ended $name"
        elif [ "$left" = 1 ]; then
            echo "unseen $name"
        elif [ "$left" = 2 ]; then
            echo "stuck $name"
        else
            signal
        fi
        return
        ;;
    esac
    # A command whose group is not written down may run all the same.
    if [ ! -e "$d/pgid" ] && [ ! -e "$d/status" ] && named "$d"; then
        signal
        return
    fi
    # Processes that nothing tells to be of this command get no signal.
    running "$d"
    if [ $? = 2 ]; then
        if [ "$why" = cancel ] && [ -e "$d/status" ] && ! alive "$d"; then
            echo "ended $name"
        else
            echo "stuck $name"
        fi
        return
    fi
    if [ -n "$other" ]; then
        if running "$d"; then
            signal
        elif [ "$rest" = unrun ] || [ "$(readlink "$d/start" 2>/dev/null)" = connection ]; then
            echo "never $name"
        elif [ -e "$d/status" ]; then
            echo "ended $name"
        else
            echo "lost $name"
        fi
        return
    fi
    there=
    [ ! -d "$d" ] || there=1
    mkdir -p "$d" 2>/dev/null
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        # What runs comes before the mark.
        running "$d"
        case $? in
        0) signal ;;
        2)
            if [ "$why" = cancel ] && [ -e "$d/status" ] && ! alive "$d"; then
                echo "ended $name"
            else
                echo "stuck $name"
            fi
            ;;
        *)
            # A halt that finds no folder of a command that may have run cannot say it never will.
            if [ "$why" = halt ] && [ "$rest" != unrun ] && [ -z "$there" ]; then
                echo "lost $name"
            else
                echo "never $name"
            fi
            ;;
        esac
    # A status alone ends nothing: a command can write one. A halt also stops what an ended command
    # left behind, a cancel leaves it.
    elif [ -e "$d/status" ] && ! alive "$d" && { [ "$why" = cancel ] || ! running "$d"; }; then
        echo "ended $name"
    elif running "$d"; then
        signal
    else
        # The first reason stays. A command that is not there yet reads it before it starts.
        ln -sT "$why" "$d/stop" 2>/dev/null
        if running "$d"; then
            signal
        elif alive "$d"; then
            # The script is there until the command has said which its group is.
            if [ ! -e "$d/pgid" ] && [ ! -L "$d/pgid" ] && [ -e "$d/script" ]; then
                echo "signalled $name"
                return
            fi
            # A supervisor of a command that just ended is about to write so.
            sleep 1
            running "$d"
            left=$?
            if [ "$left" = 0 ]; then
                signal
            elif [ "$left" = 2 ]; then
                echo "stuck $name"
            elif [ -e "$d/status" ] || ! alive "$d"; then
                echo "ended $name"
            else
                echo "stuck $name"
            fi
        elif [ -e "$d/status" ]; then
            echo "ended $name"
        elif { [ -e "$d/pgid" ] || [ -L "$d/pgid" ]; } &&
            case $(first "$d/pgid") in [1-9]*" "*" "*) false ;; esac; then
            echo "stuck $name"
        else
            echo "unseen $name"
        fi
    fi
}

# limited <item>: one, for no longer than 5 s.
limited() {
    one "$1" &
    job=$!
    (sleep 5 && kill -s KILL "$job") >/dev/null 2>&1 &
    guard=$!
    wait "$job"
    kill "$guard" 2>/dev/null
}

for item; do
    if [ "$item" = / ]; then
        wait
    else
        limited "$item" &
    fi
done
wait
[ -z "$other" ] || { echo changed; exit 0; }
# After every signal, so that no command waits for the disk.
sync -f "$root" 2>/dev/null || sync
