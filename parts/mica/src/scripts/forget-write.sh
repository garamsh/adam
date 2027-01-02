# forget-write <state folder> <mark> <note> <key>: removes the temporary file a write of this key
# noted, and the note.
check_mark "$1" "$2"
own_folder "$1/writes"
if [ -e "$3" ] || [ -L "$3" ]; then
    path=$(bytes "$3" 0 4096)
    # Only what a write of this key makes, whatever the note says.
    case $path in /.adam-"$4".tmp | /*/.adam-"$4".tmp) rm -f -- "$path" ;; esac
    rm -rf -- "$3"
fi
