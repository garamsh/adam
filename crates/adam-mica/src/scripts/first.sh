# first <file>: the first line of a regular file, of which no more than 200 bytes are read.
first() {
    [ ! -f "$1" ] || head -c 200 -- "$1" 2>/dev/null | head -n 1
}
