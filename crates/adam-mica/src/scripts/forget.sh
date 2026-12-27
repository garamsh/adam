# forget <state folder> <mark> <key>...: the core let go of these. Their outputs stay 7 days, or until
# all that were let go of hold more than 1 GiB, the oldest first; the folders stay 7 days, against
# an exec that comes very late.
check_mark "$1" "$2"
root=$1/commands
shift 2
for key; do
    for d in "$root/$key".*; do
        [ ! -d "$d" ] || [ -e "$d/forgotten" ] || : >"$d/forgotten"
    done
done
now=$(date +%s)
total=0
ls -t -- "$root"/*/forgotten 2>/dev/null | while IFS= read -r mark; do
    d=${mark%/forgotten}
    if [ $((now - $(stat -c %Y -- "$mark"))) -gt 604800 ]; then
        rm -rf -- "$d"
    elif [ -f "$d/out" ]; then
        total=$((total + $(stat -c %s -- "$d/out")))
        [ "$total" -le 1073741824 ] || rm -f -- "$d/out"
    fi
done
