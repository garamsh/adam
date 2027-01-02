# forget <state folder> <mark> <key>... / ["<name> <number> <start time> <boot id>"]...: the core let go of these. Their outputs stay 7 days, or until
# all that were let go of hold more than 1 GiB, the oldest first; the folders stay 7 days, against
# an exec that comes very late.
check_mark "$1" "$2"
root=$1/commands
own_folder "$root"
shift 2
keys=
while [ $# -gt 0 ] && [ "$1" != / ]; do
    keys="$keys $1"
    shift
done
[ $# -eq 0 ] || shift
# The groups the connection knows of, which need no file.
for item; do
    read -r name pgid began booted <<END
$item
END
    group_runs "$root/$name"
    [ $? = 1 ] || echo "left ${name%.*}"
done
# Keys hold no space and no sign of a pattern.
for key in $keys; do
    for d in "$root/$key".*; do
        # A link is a file of its own time, and making one opens nothing.
        [ ! -d "$d" ] || [ -L "$d" ] || ! is_record "${d##*/}" ||
            ln -sT forgotten "$d/forgotten" 2>/dev/null
    done
done
# `left <key>` for each whose processes are not gone: a halt still has to reach them.
for key in $keys; do
    for d in "$root/$key".*; do
        running "$d"
        [ $? = 1 ] || echo "left $key"
    done
done
now=$(date +%s)
total=0
ls -td -- "$root"/*/forgotten 2>/dev/null | while IFS= read -r mark; do
    d=${mark%/forgotten}
    [ ! -L "$d" ] && is_record "${d##*/}" || continue
    if [ $((now - $(stat -c %Y -- "$mark"))) -gt 604800 ]; then
        rm -rf -- "$d"
    elif [ -f "$d/out" ]; then
        total=$((total + $(stat -c %s -- "$d/out")))
        [ "$total" -le 1073741824 ] || rm -f -- "$d/out"
    fi
done
# The marks of forgotten conversations stay as long, and go with what came to the folder since.
for mark in "$root"/erased.*; do
    [ -L "$mark" ] && is_prefix "${mark##*/erased.}" &&
        [ $((now - $(stat -c %Y -- "$mark"))) -gt 604800 ] || continue
    for d in "$root/${mark##*/erased.}"*; do
        ! is_record "${d##*/}" || rm -rf -- "$d"
    done
    rm -f -- "$mark"
done
