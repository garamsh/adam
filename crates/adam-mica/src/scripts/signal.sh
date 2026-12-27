# signal <commands folder> <key> <name>: to the whole group of the command under that key, if it
# runs. Prints one word.
for d in "$1/$2".*; do
    if [ -d "$d" ] && [ ! -e "$d/status" ] && alive "$d" && read -r pgid <"$d/pgid" 2>/dev/null &&
        kill -s "$3" -- "-$pgid" 2>/dev/null; then
        echo sent
        exit 0
    fi
done
echo not-running
