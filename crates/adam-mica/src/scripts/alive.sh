# alive <command folder>: whether the supervisor that wrote its number there still lives. Process
# numbers are used again, so its start time and the boot id count too.
alive() {
    read -r pid started boot <<END
$(first "$1/supervisor")
END
    case $pid in "" | *[!0-9]*) return 1 ;; esac
    read -r now </proc/sys/kernel/random/boot_id
    [ "$boot" = "$now" ] &&
        [ "$(sed 's/.*) //' "/proc/$pid/stat" 2>/dev/null | cut -d' ' -f20)" = "$started" ]
}

# running <command folder>: whether processes of the command are left, with `pgid` set to their
# group. It does not ask the supervisor, which can die and leave the command running.
running() {
    read -r pgid began booted <<END
$(first "$1/pgid")
END
    group_runs
}

# group_runs: whether processes are left of the group `pgid`, whose first process began at `began`
# in the boot `booted`.
group_runs() {
    # What is signalled is this number's group: a command can write anything here.
    case $pgid in "" | 0* | 1 | *[!0-9]*) return 1 ;; esac
    read -r now </proc/sys/kernel/random/boot_id
    [ "$booted" = "$now" ] || return 1
    if of=$(sed 's/.*) //' "/proc/$pgid/stat" 2>/dev/null) && [ -n "$of" ]; then
        [ "$(echo "$of" | cut -d' ' -f20)" = "$began" ]
    else
        # The first process is gone. Its number goes to no new process while the group has one left.
        kill -s 0 -- "-$pgid" 2>/dev/null
    fi
}
