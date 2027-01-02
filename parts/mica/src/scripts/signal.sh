# signal <state folder> <mark> <key> <name>: to the whole group of the command under that key, if it
# runs. Prints one word.
check_mark "$1" "$2"
for d in "$1/commands/$3".*; do
    if [ -d "$d" ] && { [ ! -e "$d/status" ] || alive "$d"; } && running "$d" &&
        kill -s "$4" -- "-$pgid" 2>/dev/null; then
        echo sent
        exit 0
    fi
done
echo not-running
