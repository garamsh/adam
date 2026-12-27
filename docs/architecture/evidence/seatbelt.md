# What Seatbelt closes on macOS

Records what was measured on 2026-12-27 of Seatbelt, macOS's own sandbox, as the wall of the [PC sandbox](../computers.md#the-pcs-own-sandbox). It is not kept current.

**No part of Adam ran in it.** The launcher does not build for macOS: its boxes are written for Linux only. What was measured is a small program that tries each thing twice, outside a box and in one, so that a refusal counts only where the same thing works outside. That program is not kept; the [profile](#the-profile) is below.

Measured on a runner of GitHub with macOS 26.7.3 (25G342) on Apple silicon. **System Integrity Protection is off on these runners**, unlike on a person's Mac. Labels: **[M]** measured, **[I]** inferred.

## Conclusion

Seatbelt closes the network, the files and the programs outside a box well enough for a box of ours. Five things that a box on Linux has are missing, and the launcher would need another way for each:

1. **No places of its own.** A box sees the machine's paths. A folder cannot be at `/work` when it is not there on the machine, and there is no `/run/adam`, no `/home/agent` and no empty `/tmp` [I].
2. **No first process.** A program that leaves its session outlives its box, and a command can kill the supervisor that is in the box with it [M]. On Linux the kernel ends all with the first process, which nothing in the box can kill.
3. **No loopback of its own.** Either a box cannot listen on `localhost`, or it reaches every service of the machine there [M].
4. **No limit on memory, and one on processes only for the whole user** [M].
5. **The environment of other processes is open** [M]. A program of the same person may have a key there [I].

And Apple calls the tool that starts it, `sandbox-exec`, deprecated.

## What was tried

| Tried from a box | Result |
|---|---|
| TCP to the internet and to loopback, UDP, a name to resolve, a port to listen on | refused [M] |
| its door, one named Unix socket | works [M] |
| another Unix socket | refused [M] |
| read a file outside: by its path, by its inode (`/.vol`), by the path of the data volume, by a symbolic link, by a hard link | refused [M] |
| list or write a folder outside, or that of another box | refused [M] |
| `stat` of a file outside | works, unless the profile names whose metadata may be read; then refused, and `sh`, `perl` and `zsh` still start [M] |
| read a descriptor that it inherited of a file outside | works, as on Linux; the launcher hands over descriptors on purpose [M] |
| signal a process outside, or in another box, also one with the same profile and values | refused [M] |
| shared memory (System V) of outside | refused [M] |
| a second, looser box inside the first | refused; no box can be started in a box at all [M] |
| `sudo`, a job for `launchd` | refused [M] |
| `osascript`, to have a file outside read | refused [M] |
| the keychain, the clipboard, a person's settings | refused [M] |
| list the processes of the machine | works with `sysctl-read`; refused when the profile names the values that may be read [M] |
| read the environment of a process outside that is the same user's | **works**. No rule that was tried closes it but one without `sysctl-read`, and then no Go program starts [M] |

### The end of a box

- A process that starts a session of its own is left when the box's process group is killed, and when `sandbox-exec` ends [M].
- `kill(-1)` from inside ends all of that box and nothing else, neither the machine's processes nor another box's. It ends the caller too [M].
- A supervisor in the box can instead signal every process of the machine one by one until none is left that it may signal. Against a program that starts itself anew without end this took 2 rounds, 5 times of 5, and left the other box and the machine alone [M].
- A box started later with the same profile and values may not signal what an earlier one left [M]. So only a process that is in the box can clean it up, and a command can kill that process first [M].

### Programs

- `sh`, `zsh`, `perl` and the usual small programs run with the system's folders alone [M].
- `git`, `python3` and `cc` in `/usr/bin` are stand-ins for Apple's developer tools. They run when the box may read those tools' folder; without it they fail [M]. Homebrew's programs run when `/opt/homebrew` may be read [M].
- `ps` does not run, since it is setuid [I].
- A program that makes a Unix socket in its own folder needs a rule for that. The rule opens neither the internet nor a socket outside [M].
- `multiprocessing` of Python needs a rule for POSIX semaphores, and works with it [M].

### Limits

- `ulimit -v` is refused by the system, and 400 MiB were used after asking for 100 [M]. macOS has no control groups [I].
- `ulimit -u` works, and counts all processes of the user, not those of the box [M].

## How long it can be used

- The manual of `sandbox-exec` on macOS 26.7.3 begins with "DEPRECATED" and sends to App Sandbox [M]. The language of its profiles has no documentation from Apple that we found.
- It is still used by others for the same purpose: [Bazel](https://github.com/bazelbuild/bazel/blob/fdd85c86597d252bae5d231324971832508ed6db/src/main/java/com/google/devtools/build/lib/sandbox/DarwinSandboxedSpawnRunner.java) and Anthropic's [sandbox-runtime](https://github.com/anthropic-experimental/sandbox-runtime/tree/47408b1994099a3c42dbb849e95d225dbfabaf2b) call it. This makes a sudden end less likely, and promises nothing.

| Another way | What speaks for it | What speaks against it |
|---|---|---|
| App Sandbox, which Apple names | supported | made for an app that is signed with its rights fixed in it [I], while a spec names folders and doors at each start |
| Endpoint Security for one's own descendants, `es_new_descendants_client` | new in macOS 27; needs no root; asks a program of ours before a descendant opens a file or starts a program ([header](https://github.com/HarfangLab/endpoint-sec/issues/169), as copied by others) | needs an entitlement that Apple grants on request; according to [one project](https://github.com/pulseengine/zwinger/issues/67) it filters no IP traffic, so it does not replace the wall alone |
| A Linux VM for each box, as Apple's [container](https://github.com/apple/container/tree/bdd226e5a20c2557eb091a48ae4551088a0925c8) does, or on the Virtualization framework itself | supported; a kernel of its own; our Linux box could run in it as it is [I] | needs Apple silicon and macOS 26 or later; commands run on Linux and not on the person's macOS, so the tools they installed are not there [I] |

**Recommendation.** For commands that need no macOS, a Linux VM is the way that Apple supports and that keeps one design for both systems. Seatbelt is the way for commands that have to run on macOS itself, with the five gaps written down for the person. Which of the two comes first is not decided here; [adam#71](https://github.com/garamsh/adam/issues/71) is to.

## Not tried

- A Mac with System Integrity Protection on, where the environment of some processes may be closed to all, an Intel Mac, and macOS 27.
- A request over TLS through the door, and whether a program finds the certificates it trusts.
- Cameras, screens, USB devices and other services of the system by name. The profile allows none of them.
- Reading another process's memory.
- Apple's own words on `sandbox-exec` in its developer forum: the pages could not be opened.

## The profile

`WORK` is the box's folder, `DOOR` its socket and `SELF` the program that tried.

```scheme
(version 1)
(deny default)
(allow process-exec* (subpath "/bin") (subpath "/usr") (literal (param "SELF")))
(allow process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* (literal "/") (subpath "/bin") (subpath "/usr") (subpath "/System") (subpath "/Library/Apple") (subpath "/private/var/db/dyld") (subpath "/private/var/db/timezone") (literal "/dev/null") (literal "/dev/urandom") (literal "/dev/random") (literal (param "SELF")))
(allow file-write-data (literal "/dev/null"))
(allow file-read* file-write* (subpath (param "WORK")))
(allow network-outbound (literal (param "DOOR")))
```

These changed one thing each: `sysctl-read` with a list of names, metadata only of the folders above the box's own, the developer tools and Homebrew to read, Unix sockets in the box's folder, and loopback.
