# alive <command folder>: whether the supervisor that wrote its number there still lives. Process
# numbers are used again, so its start time and the boot id count too. One that has ended and that
# nobody has collected does not live: it keeps its number where the first process of the computer
# collects none.
alive() {
    read -r pid started boot <<END
$(first "$1/supervisor")
END
    case $pid in "" | *[!0-9]*) return 1 ;; esac
    read -r now </proc/sys/kernel/random/boot_id
    [ "$boot" = "$now" ] || return 1
    stat=$(sed 's/.*) //' "/proc/$pid/stat" 2>/dev/null)
    case $stat in "" | [ZXx]*) return 1 ;; esac
    [ "$(echo "$stat" | cut -d' ' -f20)" = "$started" ]
}

# running <command folder>: group_runs for the group `pgid` names there. It does not ask the
# supervisor, which can die and leave the command running.
running() {
    read -r pgid began booted <<END
$(first "$1/pgid")
END
    group_runs "$1"
}

# named <command folder>: looks for a process that carries the name of the command, and takes its
# group for `pgid`, `began` and `booted`. For a command of which no group is written down.
named() {
    for environ in $(grep -lzxF -- "ADAM_COMMAND=$1" /proc/[0-9]*/environ 2>/dev/null); do
        pgid=$(sed 's/.*) //' "${environ%/environ}/stat" 2>/dev/null | cut -d' ' -f3)
        began=$(sed 's/.*) //' "/proc/$pgid/stat" 2>/dev/null | cut -d' ' -f20)
        began=${began:-0}
        read -r booted </proc/sys/kernel/random/boot_id
        ! group_runs "$1" || return 0
    done
    return 1
}

# group_runs <command folder>: what is left of the group `pgid`, whose first process began at `began`
# in the boot `booted`: 0 processes of the command, 1 none of them, 2 processes that nothing tells
# to be the command's. A string, so that the `KILL` that comes later can look again.
of_group='
# members: `<number> <start time>` of each process of the group `pgid` that runs.
members() {
    sed -s -z -n "s/^\([0-9]*\) (.*) [^ZXx] [0-9]* $pgid \([^ ]* \)\{16\}\([0-9]*\) .*/\1 \3/p" \
        /proc/[0-9]*/stat 2>/dev/null | tr "\0" "\n"
}
group_runs() {
    # What is signalled is this number for a group: a command can write anything here.
    case $pgid in "" | 0* | 1 | *[!0-9]*) return 1 ;; esac
    read -r now </proc/sys/kernel/random/boot_id
    [ "$booted" = "$now" ] || return 1
    if of=$(sed "s/.*) //" "/proc/$pgid/stat" 2>/dev/null) && [ -n "$of" ]; then
        [ "$(echo "$of" | cut -d" " -f20)" = "$began" ] || return 1
        case $of in
        [ZXx]*)
            # It ended and nobody has collected it, or threads of it go on. It still holds the
            # number, so all that is left in the group is of the command.
            [ "$(echo "$of" | cut -d" " -f18)" -gt 1 ] || [ -n "$(members)" ]
            ;;
        esac
        return
    fi
    # The first process is gone. Once the group has none left, its number goes to a new one, whose
    # first process can end as well: only what carries the name of the command is of it.
    kill -s 0 -- "-$pgid" 2>/dev/null || return 1
    left=$(members)
    [ -n "$left" ] || return 1
    for member in $(echo "$left" | cut -d" " -f1); do
        ! grep -qzxF -- "ADAM_COMMAND=$1" "/proc/$member/environ" 2>/dev/null || return 0
    done
    return 2
}
'
eval "$of_group"
