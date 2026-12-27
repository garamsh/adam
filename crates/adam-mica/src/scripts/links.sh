# links.sh <path>: when a part of the path is a symbolic link, prints where the path leads.
p=$1
while [ "$p" != / ] && [ -n "$p" ]; do
    if [ -L "$p" ]; then
        readlink -m -- "$1"
        exit 0
    fi
    p=${p%/*}
done
