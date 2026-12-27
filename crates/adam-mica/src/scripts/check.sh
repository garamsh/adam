# check.sh <state folder> <new mark>: refuses a computer the connection cannot work on, and prints
# one line each: uid, gid, user, working folder, mark.
set -eu
for tool in sh setsid ln env dd sync sha256sum readlink stat; do
    command -v "$tool" >/dev/null || { echo "the computer has no $tool" >&2; exit 3; }
done
env --default-signal=INT true 2>/dev/null || { echo "env knows no --default-signal" >&2; exit 3; }
mkdir -p "$1"
case $(stat -f -c %T "$1") in
tmpfs | ramfs) echo "the folder $1 is in memory" >&2 && exit 3 ;;
esac
if [ ! -e "$1/mark" ]; then
    printf '%s\n' "$2" >"$1/mark.$$"
    ln -T "$1/mark.$$" "$1/mark" 2>/dev/null || [ -e "$1/mark" ]
    rm -f "$1/mark.$$"
    sync "$1/mark" "$1"
fi
# ln has to know -T.
if ln -T "$1/mark" "$1/mark" 2>&1 | grep -qiE 'invalid|unrecognized|unknown'; then
    echo "ln knows no -T" >&2
    exit 3
fi
id -u
id -g
id -un
pwd
cat "$1/mark"
