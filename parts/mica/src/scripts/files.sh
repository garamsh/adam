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

# What the connection keeps in `commands` and `writes` is told by its name: a computer may hold
# other things there, and nothing else is removed.

# is_key <name>: `<conversation>-<number>`.
is_key() {
    case ${1%-*} in "$1" | "" | *[!0-9a-z-]*) return 1 ;; esac
    case ${1##*-} in "" | *[!0-9a-f]*) return 1 ;; esac
}

# is_record <name>: the folder of one sending, `<key>.<number>`.
is_record() {
    case ${1##*.} in "$1" | "" | *[!0-9]*) return 1 ;; esac
    is_key "${1%.*}"
}

# is_prefix <name>: what the keys of one conversation begin with.
is_prefix() {
    case $1 in *[!0-9a-z-]*) return 1 ;; ?*-) return 0 ;; esac
    return 1
}

# is_note <name>: of a write, or of one half written.
is_note() {
    is_key "$1" && return
    case ${1##*.} in ??????) is_key "${1%.*}" ;; *) return 1 ;; esac
}

# own_folder <path>: removes a link that is in the place of a folder of the connection, so that
# nothing is done through it.
own_folder() {
    [ ! -L "$1" ] || rm -f -- "$1"
}
