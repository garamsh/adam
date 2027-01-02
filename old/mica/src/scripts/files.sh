# A command can put anything in the place of its files: a pipe that nobody writes, a folder, a link,
# a file without end. Every script opens them only through these two, and makes one by `ln -T`, which
# opens nothing that is there.

# bytes <file> <skip> <count>: of a regular file that is no link, without ever waiting for it.
bytes() {
    [ -f "$1" ] && [ ! -L "$1" ] &&
        timeout -s KILL 5 dd if="$1" iflag=nofollow,nonblock,skip_bytes,count_bytes,fullblock \
            skip="$2" count="$3" bs=64K status=none 2>/dev/null
}

# first <file>: its first line, of which no more than 200 bytes are read.
first() {
    bytes "$1" 0 200 | head -n 1
}
