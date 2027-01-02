# signal <state folder> <mark> <key> <name> <sending folder>: to the whole group of the command under
# that key, if it runs. Prints one word.
check_mark "$1" "$2"
# So that a later question about this sending finds a folder, and never says that it did not start.
mkdir -p "$5" 2>/dev/null
if ! ln -sT signal "$5/start" 2>/dev/null && [ -L "$5/start" ]; then
    echo taken
    exit 0
fi
sync "$5" "${5%/*}" 2>/dev/null
for d in "$1/commands/$3".*; do
    if [ -d "$d" ] && { [ ! -e "$d/status" ] || alive "$d"; } && running "$d" &&
        kill -s "$4" -- "-$pgid" 2>/dev/null; then
        echo sent
        exit 0
    fi
done
echo not-running
