# stop <cancel|halt> <state folder> <mark> <name>...: tells each command to stop, each by itself, so
# that none waits for another. Prints `<word> <name>` for each, in no order: `never` (it will not
# start), `ended`, `signalled`, `unseen` (nothing is left to signal and no end was written), or
# `stuck` (it may run and no signal reaches it). Where the mark
# is another it makes nothing, signals what runs under these names and prints `changed`: a command
# can write the mark, and process numbers are checked against this boot.
why=$1 root=$2/commands
now_mark=$(first "$2/mark")
other=
[ "$now_mark" = "$3" ] || other=1
shift 3

# The group gets no say between the signal and the reason: it is stopped while that is written.
signal() {
    kill -s STOP -- "-$pgid" 2>/dev/null
    ln -sT "$why" "$d/stop" 2>/dev/null
    kill -s TERM -- "-$pgid" 2>/dev/null
    kill -s CONT -- "-$pgid" 2>/dev/null
    setsid -f sh -c 'sleep 10; kill -s KILL -- "-$1"' sh "$pgid" </dev/null >/dev/null 2>&1
    echo "signalled $name"
}

one() {
    name=$1 d=$root/$1
    if [ -n "$other" ]; then
        ! running "$d" || signal >/dev/null
        return
    fi
    mkdir -p "$d" 2>/dev/null
    if ln -sT connection "$d/start" 2>/dev/null || [ "$(readlink "$d/start")" = connection ]; then
        echo "never $name"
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
            if running "$d"; then
                signal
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

# limited <name>: one, for no longer than 5 s.
limited() {
    one "$1" &
    job=$!
    (sleep 5 && kill -s KILL "$job") >/dev/null 2>&1 &
    guard=$!
    wait "$job"
    kill "$guard" 2>/dev/null
}

for name; do
    limited "$name" &
done
wait
[ -z "$other" ] || { echo changed; exit 0; }
# After every signal, so that no command waits for the disk.
sync -f "$root" 2>/dev/null || sync
