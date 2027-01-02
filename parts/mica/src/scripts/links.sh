# links.sh <path> <folder or empty>: when a part of the path is a symbolic link, prints `link` and
# where the path leads, or `outside` when that is not in the folder.
p=$1
while [ "$p" != / ] && [ -n "$p" ]; do
    if [ -L "$p" ]; then
        to=$(readlink -m -- "$1") || exit 1
        if [ -n "$2" ]; then
            of=$(readlink -m -- "$2") || exit 1
            case $to/ in "${of%/}"/*) ;; *) echo outside && exit 0 ;; esac
        fi
        printf 'link %s\n' "$to"
        exit 0
    fi
    p=${p%/*}
done
