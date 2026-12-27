# ADR 0020: The `.deb` gives the boxes a bubblewrap and an AppArmor profile of their own

> Status: accepted
> Date: 2026-12-27

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Ubuntu sets `kernel.apparmor_restrict_unprivileged_userns=1`. A program that AppArmor has no profile for still makes a user namespace, but has no rights in it, and bubblewrap then makes no box: `bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted`. The launcher does not start.

Tried in virtual machines with the images of Ubuntu 24.04.5 (AppArmor 4.0.1, bubblewrap 0.9.0) and 26.04.1 (5.0.2, 0.11.1):

| Program | 24.04 | 26.04 |
|---|---|---|
| `/usr/bin/bwrap` | no box | a box, by a profile that Ubuntu brings |
| a copy of it at another path, without a profile | no box | no box |
| the copy with the profile of this decision | a box | a box |

AppArmor finds a profile by the path of the program and follows no link.

The limit protects the kernel from any program of the person, not only from those in our boxes. So what matters is also what others can do with a program that we let through it. A program that runs as the person outside a box can take the rights of such a program's profile, in a new namespace and not over the PC, in more than one way: it has the program do something for it, loads its own code into it with `LD_PRELOAD`, moves to the profile by its name (`aa-exec`), or takes over a process below the profile that it started (`ptrace`). A profile that is narrow in what bubblewrap starts closes the first of them:

| What another program does with the copy | Profile that allows all (`flags=(unconfined)`, `userns`) | The profile of this decision |
|---|---|---|
| has bubblewrap start a program with all capabilities in a namespace, which makes a network device and mounts | works | refused |
| loads its own code into bubblewrap with `LD_PRELOAD` | works | works |

A default Ubuntu 24.04 has these ways already, through the profiles that it brings for other programs. Qualys published three in March 2025, [by name with `aa-exec`, through busybox and with `LD_PRELOAD`](https://www.openwall.com/lists/oss-security/2025/03/27/6). [Ubuntu's answer](https://discourse.ubuntu.com/t/understanding-apparmor-user-namespace-restriction/58007) calls them limits of a hardening and names `kernel.apparmor_restrict_unprivileged_unconfined=1`, off by default, against the way by name. In the image of 24.04.5 a program still gets rights in a namespace by the names of the profiles `chrome` and `trinity`.

### Options rejected

| Option | Why not |
|---|---|
| A profile for `/usr/bin/bwrap` | it changes what holds for every other user of that program, and on 26.04 it would stand against Ubuntu's own |
| A profile that allows all, for a copy, as garam has it | any program gets a namespace with rights through it, see the table |
| Telling the person to turn the limit off | it takes the protection from the whole system |
| A copy that is part of the package | it would not get Ubuntu's security updates of bubblewrap |

## Decision

1. The `.deb` acts only where it is needed: AppArmor's limit is on, and `/usr/bin/bwrap`, tried as a user without rights, makes no box. No release is named. Elsewhere, as on Ubuntu 26.04 and Debian 13, it puts nothing in place.
2. Where it is needed, the package makes `/usr/libexec/adam/bwrap`, a copy of `/usr/bin/bwrap` with no setuid bit, and puts `/etc/apparmor.d/adam-bwrap` in place, a profile for that path alone. bubblewrap may do all it needs to build a box. What it starts, and all that this starts, has no capability, makes no user namespace and mounts nothing. It is made from AppArmor's own [`bwrap-userns-restrict`](https://gitlab.com/apparmor/apparmor/-/blob/master/profiles/apparmor/profiles/extras/bwrap-userns-restrict), and so under GPL-2.0.
3. dpkg looks again whenever `/usr/bin/bwrap` or Ubuntu's profile for it changes. The copy is then made again, or it goes with the profile when the system's bubblewrap makes boxes although the limit is on. While the limit is off, a copy that is there stays and is renewed: it may be off for a while only, as when LXD runs.
4. `adam run` gives the launcher `--bwrap` with the copy when it is there, or with what the person names. It warns when the copy is not the same as `/usr/bin/bwrap`, since a security update may be missing in it.
5. Removing the package takes the copy and the profile away, from the kernel too. So the profile is no conffile, which dpkg would leave until a purge and AppArmor would load at the next start. A person's own rules go in `/etc/apparmor.d/local/adam-bwrap`, which stays.

The other packages bring neither: their distributions do not have the limit on.

## Consequences

- Adam runs on Ubuntu with nothing to set up, and the profiles of other programs stay as they are.
- In a box with the copy the profile stands behind bubblewrap: capabilities and new user namespaces, which bubblewrap takes away, are refused by AppArmor too.
- On 24.04 the copy is one more way past Ubuntu's limit for a program that already runs as the person outside a box. Where someone closed the ways that Ubuntu left open, installing Adam opens one again. A program in a box has no use of it, since it cannot make a user namespace at all.
- Who installs Adam while the limit is off, and has it on later, has no copy until the package is installed again.
- When the copy goes, boxes that run go on, without the profile behind bubblewrap. An Adam that runs makes no new box until `adam run` is started again, since it takes the path of the copy once, at its start.

## Signs the decision was wrong

- An update of Ubuntu's bubblewrap or AppArmor after which the launcher starts no box.
- Ubuntu lets `/usr/bin/bwrap` make a box on every release that Adam supports, as 26.04 does. The copy and the profile are then put nowhere, and what makes them can go.
