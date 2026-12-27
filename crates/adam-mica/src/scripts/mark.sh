# check_mark <state folder> <mark>: ends the script with `changed` when the folder is not the one the
# connection registered, so nothing is done on a computer that took another's place.
check_mark() {
    now_mark=
    read -r now_mark 2>/dev/null <"$1/mark"
    [ "$now_mark" = "$2" ] || { echo changed; exit 0; }
}
