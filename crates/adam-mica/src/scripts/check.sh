# check.sh <state folder or empty> <new mark> <folder or empty>: refuses a computer the connection
# cannot work on, and prints one line each: uid, gid, user, working folder, shell, mark, state folder.
# A user without a name is told by its number.
set -eu
if [ -n "$3" ]; then
    case $3 in /*) ;; *) echo "the folder $3 is not absolute" >&2 && exit 3 ;; esac
    cd -- "$3" 2>/dev/null || { echo "the folder $3 cannot be entered" >&2 && exit 3; }
fi
folder=$(pwd)
state=${1:-${folder%/}/.adam}
set -- "$state" "$2"
for tool in sh setsid ln env sync sha256sum readlink stat stdbuf mkfifo head tail wc sed cut date dd timeout mktemp mv; do
    command -v "$tool" >/dev/null || { echo "the computer has no $tool" >&2; exit 3; }
done
env --default-signal=INT true 2>/dev/null || { echo "env knows no --default-signal" >&2; exit 3; }
mkdir -p "$1"
case $(stat -f -c %T "$1") in
tmpfs | ramfs) echo "the folder $1 is in memory" >&2 && exit 3 ;;
esac
# A mark that is none, which a command can make of it, is another memory: it gets a new one.
if [ -e "$1/mark" ] || [ -L "$1/mark" ]; then
    held=$(first "$1/mark")
    case $held in *[!0-9a-f]*) held= ;; esac
    [ "${#held}" -eq 32 ] || rm -rf -- "$1/mark"
fi
if [ ! -e "$1/mark" ]; then
    new=$(mktemp "$1/mark.XXXXXX")
    printf '%s\n' "$2" >"$new"
    ln -T "$new" "$1/mark" 2>/dev/null || [ -e "$1/mark" ]
    rm -f "$new"
    sync "$1/mark" "$1"
fi
# ln has to know -T.
case $(ln -T "$1/mark" "$1/mark" 2>&1) in
*invalid* | *unrecognized* | *unknown*) echo "ln knows no -T" >&2 && exit 3 ;;
esac
uid=$(id -u)
# GNU id prints the number and fails for a user without a name.
user=$(id -un 2>/dev/null) || user=$uid
printf '%s\n' "$uid"
id -g
printf '%s\n' "$user"
printf '%s\n' "$folder"
command -v sh
first "$1/mark"
printf '%s\n' "$1"
