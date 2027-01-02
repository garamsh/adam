# supervisor <command folder> <working folder> <most output> <shell>
# Runs in a session of its own, holding nothing of the exec that started it.
d=$1 folder=$2 max=$3 shell=$4
# Only the command is to end by these; it gets them back below.
trap '' TERM INT HUP
started=$(sed 's/.*) //' "/proc/$$/stat" | cut -d' ' -f20)
read -r boot </proc/sys/kernel/random/boot_id
printf '%s %s %s\n' "$$" "$started" "$boot" >"$d/supervisor.tmp" &&
    mv "$d/supervisor.tmp" "$d/supervisor" && sync "$d/supervisor" || exit 1
# The start mark: only one can make it.
ln -sT supervisor "$d/start" 2>/dev/null || exit 0
sync "$d"
report() {
    printf '%s\n' "$*" >"$d/status.tmp" && sync "$d/status.tmp" && mv "$d/status.tmp" "$d/status"
    # At once: it is done with the command, also while the disk takes its time below.
    rm -f "$d/supervisor" "$d/script" "$d"/env.*
    sync "$d"
    exit 0
}
cd -- "$folder" 2>/dev/null || report folder
: >"$d/out" && mkfifo "$d/pipe" || report noroom
# Keeps the first bytes of the output and counts the rest.
{
    stdbuf -o0 head -c "$max" >"$d/out"
    wc -c >"$d/dropped.tmp" && mv "$d/dropped.tmp" "$d/dropped"
} <"$d/pipe" &
# A shell ignores INT and QUIT in what it starts in the background. What setsid itself says goes to
# a file of its own: it speaks when a signal ended the command.
inner='d=$1 shell=$2
exec 2>&1
began=$(sed "s/.*) //" "/proc/$$/stat" | cut -d" " -f20)
read -r boot </proc/sys/kernel/random/boot_id
printf "%s %s %s\n" "$$" "$began" "$boot" >"$d/pgid.tmp" && mv "$d/pgid.tmp" "$d/pgid" || exit 126
if [ -e "$d/stop" ] || [ -L "$d/stop" ]; then kill -s TERM "$$"; fi
# The connection reads the group first. Where it does not say so within 5 s, the command goes on.
n=0
while [ ! -L "$d/go" ] && [ "$n" -lt 250 ]; do
    sleep 0.02
    n=$((n + 1))
done
script=$(cat "$d/script" && echo .) || exit 126
set --
n=1
while [ -e "$d/env.$n" ]; do
    variable=$(cat "$d/env.$n" && echo .) || exit 126
    set -- "$@" "${variable%.}"
    n=$((n + 1))
done
rm -f "$d/script" "$d"/env.*
# The name tells its processes from others that got the number of its group later.
exec env -- "$@" "ADAM_COMMAND=$d" "$shell" -c "${script%.}"'
env --default-signal=INT,QUIT,TERM,HUP setsid -f -w "$shell" -c "$inner" adam-command "$d" \
    "$shell" </dev/null >"$d/pipe" 2>"$d/setsid" &
wait "$!"
code=$?
how=exit
[ ! -s "$d/setsid" ] || how=signal code=$((code & 127))
# A process the command left behind may hold the output open; the end does not wait for it.
waited=0
while [ ! -e "$d/dropped" ] && [ "$waited" -lt 20 ]; do
    sleep 0.05
    waited=$((waited + 1))
done
bytes=$(stat -c %s "$d/out")
dropped=0
if [ -e "$d/dropped" ]; then
    read -r dropped <"$d/dropped"
elif [ "$bytes" -ge "$max" ]; then
    # Who holds the output open may have written past the most; how much is not known.
    dropped=1
fi
stop=-
[ ! -L "$d/stop" ] || stop=$(readlink "$d/stop")
rm -f "$d/pipe" "$d/setsid"
sync "$d/out"
report "$how $code $bytes $dropped $stop"
