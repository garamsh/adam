# start <command folder> <supervisor> <what the supervisor takes after the folder>...
d=$1 supervisor=$2
shift 2
mkdir -p "${d%/*}" 2>/dev/null
if ! mkdir "$d" 2>/dev/null; then
    if [ -d "$d" ]; then echo exists; else echo noroom; fi
    exit 0
fi
sync "$d" "${d%/*}"
setsid -f sh -c "$supervisor" adam-supervisor "$d" "$@" </dev/null >/dev/null 2>&1
echo started
