# Release

Governs what a release of Adam holds, how it is packed and where it is put.

The packages and archives are built and installed in CI. Nothing is published yet, and there is no image.

## Current decisions

### What a release holds

Each for Linux on amd64 and arm64:

| Artifact | For | What is in it |
|---|---|---|
| Package `adam`: `.deb`, `.rpm`, `.pkg.tar.zst` | a PC | `/usr/bin/adam`, the other programs and [sluice](boxes.md#which-sluice-serves-which-boxes) in `/usr/libexec/adam/`, the notices in `/usr/share/doc/adam/` |
| Archive `adam` | a PC without one of these package managers | the same tree. `adam` finds the others at `../libexec/adam/`, so it works wherever it is unpacked |
| Archive `adam-conformance` | who writes a plugin | the suites and the fakes, and the notices |

- The packages need bubblewrap, systemd and glibc 2.39 or later. They are tried on Ubuntu 24.04, Debian 13, Fedora 44 and Arch.
- sluice is packed with Adam, at the version in `go.mod`, since the launcher runs the one that lies beside it. The build checks its digest.
- Ubuntu keeps programs that AppArmor does not know from making a box, 24.04 also `/usr/bin/bwrap`. Where the system's bubblewrap makes no box for this reason, the `.deb` makes a copy of it in `/usr/libexec/adam/` and puts an AppArmor profile for that copy in place. dpkg looks at this again with each update of bubblewrap, and removing the package takes both away ([ADR 0020](adr/0020-the-deb-gives-the-boxes-a-bubblewrap-and-an-apparmor-profile-of-their-own.md)). `adam run` names the copy to the launcher when it is there, and warns when it is not the same as the system's. On a system with this limit and no `.deb`, the person names a bubblewrap that may make a box with `adam run --bwrap`.
- No package for macOS: [the launcher does not run there](computers.md#open-questions).

### Notices

- Adam has no licence, and no package says one.
- The licences of the libraries that a program links are in the package, those of sluice too. go-licenses collects them for Go and cargo-about for Rust. The build fails for a library whose licence they do not find, and for a crate with a licence that `packaging/about.toml` does not name.
- The AppArmor profile, `packaging/apparmor/adam-bwrap`, is made from one of AppArmor and is under GPL-2.0, the only file of the repository that is. No program holds any of it. Its notice and the text of the licence lie beside it and are in the `.deb`.

### How it is built

- `make package` builds all of it for the processor of the machine, and `make package-check` installs it on clean systems, starts each program there and takes it off again. CI runs both on each processor.
- Two runs of one commit on one machine pack the same bytes: every file has the time of the commit.
- A tag is `v0.1.0`, or `v0.1.0-dev.1` and `v0.1.0-rc.1` before it. The package managers sort these before the release.
- A tool taken for this is open source and has no paid edition.

## Open questions

- Publishing, signatures and the image for a cluster ([adam#10](https://github.com/garamsh/adam/issues/10)).
- Which tool makes the package repositories is chosen together with garam.
