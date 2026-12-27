# alive <command folder>: whether the supervisor that wrote its number there still lives. Process
# numbers are used again, so its start time and the boot id count too.
alive() {
    read -r pid started boot <"$1/supervisor" 2>/dev/null || return 1
    read -r now </proc/sys/kernel/random/boot_id
    [ "$boot" = "$now" ] &&
        [ "$(sed 's/.*) //' "/proc/$pid/stat" 2>/dev/null | cut -d' ' -f20)" = "$started" ]
}
