# follow <state folder> <mark> <most output> "<name> <offset>"...: follows several commands in one exec, since the
# computer runs only so many at once. Everything comes on stdout, a line each: `running <name>`,
# `out <name> <offset> <length>` followed by that many bytes, `end <name> <status>`, `never <name>`,
# `gone <name>`, `bad <name>` where what it keeps is no file to read, and `.` while nothing happens.
check_mark "$1" "$2"
root=$1/commands
max=$3
shift 3
# Each word: name, bytes sent, whether `running` was said, turns without a supervisor.
n=$#
while [ "$n" -gt 0 ]; do
    set -- "$@" "$1 0 0"
    shift
    n=$((n - 1))
done
turns=0
nl='
'
while [ $# -gt 0 ]; do
    # First who is there and which ends are written, then one look at all sizes: an end is never
    # read before the output it counts.
    paths= n=$# i=0
    while [ "$i" -lt "$n" ]; do
        item=$1
        shift
        name=${item%% *} rest=${item#* }
        sent=${rest%% *} rest=${rest#* }
        running=${rest%% *} age=${rest#* }
        d=$root/$name
        if [ "$running" = 0 ]; then
            case $(readlink "$d/start") in
            supervisor) echo "running $name" && running=1 ;;
            connection)
                echo "never $name"
                n=$((n - 1))
                continue
                ;;
            esac
        fi
        # A command can put anything in the place of its own files.
        if { [ -L "$d/out" ] || [ -e "$d/out" ]; } &&
            { [ -L "$d/out" ] || [ ! -f "$d/out" ] || [ ! -r "$d/out" ]; }; then
            echo "bad $name"
            n=$((n - 1))
            continue
        fi
        # Looked at before the status: a supervisor writes it and then ends.
        lost=
        if [ -e "$d/supervisor" ]; then
            [ $((turns % 5)) -ne 0 ] || alive "$d" || lost=1
        else
            age=$((age + 1))
            # A supervisor that has not said who it is after 20 s is not coming.
            [ "$age" -lt 100 ] || lost=1
        fi
        status=
        if [ -e "$d/status" ]; then
            status=$(first "$d/status")
            if [ -z "$status" ]; then
                echo "bad $name"
                n=$((n - 1))
                continue
            fi
        fi
        eval "status_$i=\$status lost_$i=\$lost"
        paths="$paths $name/out"
        set -- "$@" "$name $sent $running $age"
        i=$((i + 1))
    done
    [ $# -gt 0 ] || break
    # Names hold no space.
    sizes=$nl$(cd "$root" 2>/dev/null && stat -c '%n %s' $paths 2>/dev/null)$nl
    n=$# i=0 more=
    while [ "$i" -lt "$n" ]; do
        item=$1
        shift
        name=${item%% *} rest=${item#* }
        sent=${rest%% *} rest=${rest#* }
        running=${rest%% *} age=${rest#* }
        eval "status=\$status_$i lost=\$lost_$i"
        i=$((i + 1))
        limit=0
        case $sizes in
        *"$nl$name/out "*)
            limit=${sizes#*"$nl$name/out "}
            limit=${limit%%"$nl"*}
            ;;
        esac
        if [ -n "$status" ]; then
            of=${status#* * }
            case $status in
            "exit "* | "signal "*)
                case ${of%% *} in
                "" | *[!0-9]*) limit=0 ;;
                *) [ "${of%% *}" -ge "$limit" ] || limit=${of%% *} ;;
                esac
                ;;
            *) limit=0 ;;
            esac
        fi
        [ "$limit" -le "$max" ] 2>/dev/null || limit=$max
        if [ "$limit" -gt "$sent" ]; then
            length=$((limit - sent))
            # A share for each, so that one that prints much holds up no other.
            [ "$length" -le 65536 ] || length=65536 more=1
            echo "out $name $sent $length"
            # Exactly as many bytes as said, also when the file was cut short since it was looked
            # at: what follows would be read as output otherwise.
            { bytes "$root/$name/out" "$sent" "$length"; head -c "$length" /dev/zero; } 2>/dev/null |
                head -c "$length"
            sent=$((sent + length))
        fi
        if [ -n "$status" ] && [ "$sent" -ge "$limit" ]; then
            printf 'end %s %s\n' "$name" "$status"
        elif [ -z "$status" ] && [ -n "$lost" ]; then
            echo "gone $name"
        else
            set -- "$@" "$name $sent $running $age"
        fi
    done
    turns=$((turns + 1))
    [ $((turns % 25)) -ne 0 ] || echo .
    [ -n "$more" ] || sleep 0.2
done
