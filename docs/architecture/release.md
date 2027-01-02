# Release

Governs what a release of Adam holds, how it is packed and where it is put.

The packages and archives are built and installed in CI, and a tag publishes them with the image. The first release is v0.1.0.

## Current decisions

### What a release holds

Each for Linux on amd64 and arm64:

| Artifact | For | What is in it |
|---|---|---|
| Package `adam`: `.deb`, `.rpm`, `.pkg.tar.zst` | a PC | `/usr/bin/adam`, the other programs and [sluice](boxes.md#which-sluice-serves-which-boxes) in `/usr/libexec/adam/`, the notices in `/usr/share/doc/adam/` |
| Archive `adam` | a PC without one of these package managers | the same tree. `adam` finds the others at `../libexec/adam/`, so it works wherever it is unpacked |
| Image | a body in a cluster | the same programs without `adam` and sluice, with `adam-wrapper` for the plugin containers, and the notices. It starts the core, as a user with no rights, and holds no shell |
| Archive `adam-conformance` | who writes a plugin | `adam-conformance`: the checks of the [Link contract](link.md), its stand-ins and the brain to try a body with, and the notices |

- The packages need bubblewrap, systemd and glibc 2.39 or later. They are tried on Ubuntu 24.04, Debian 13, Fedora 44 and Arch.
- sluice is packed with Adam, at the version in `go.mod`, since the launcher runs the one that lies beside it. The build checks its digest.
- Ubuntu keeps programs that AppArmor does not know from making a box, 24.04 also `/usr/bin/bwrap`. Where the system's bubblewrap makes no box for this reason, the `.deb` makes a copy of it in `/usr/libexec/adam/` and puts an AppArmor profile for that copy in place. dpkg looks at this again with each update of bubblewrap, and removing the package takes both away ([ADR 0020](adr/0020-the-deb-gives-the-boxes-a-bubblewrap-and-an-apparmor-profile-of-their-own.md)). `adam run` names the copy to the launcher when it is there, and warns when it is not the same as the system's. On a system with this limit and no `.deb`, the person names a bubblewrap that may make a box with `adam run --bwrap`.
- No package for macOS: [no body runs there](computers.md#macos).

### Notices

- Adam has no licence, and no package says one.
- The licences of the libraries that a program links are in the package, those of sluice too. cargo-about collects them and writes one file for each program, `crates-<program>.txt`. The build fails for a library whose licence they do not find, and for a crate with a licence that `packaging/about.toml` does not name.
- The AppArmor profile, `packaging/apparmor/adam-bwrap`, is made from one of AppArmor and is under GPL-2.0, the only file of the repository that is. No program holds any of it. Its notice and the text of the licence lie beside it and are in the `.deb`.

### How it is built

- `make package` builds all of it for the processor of the machine, and `make package-check` installs it on clean systems, starts each program there and takes it off again. It and `make image` fail where a program that a body in a cluster starts is missing, by the list `BODY` in the `Makefile`. `make test-guide` follows [the guides](../guide/run.md) with the `.deb` and with the archive. CI runs all three on each processor.
- Two runs of one commit on one machine pack the same bytes: every file has the time of the commit.
- `adam version` says the tag that it was built for. The check of the packages asks each installed one.
- A tag is `v0.1.0`, or `v0.1.0-dev.1` and `v0.1.0-rc.1` before it. The package managers sort these before the release.
- A tool taken for this is open source and has no paid edition.

### How it is published

- A tag `v*` starts `.github/workflows/release.yml`. It takes only a commit that the whole set of checks passed on, on `dev`.
- After a release that is no `-dev` has published, the run starts the [long run and the other rows with their full numbers](failure.md#what-has-to-pass) on the tag and does not wait for them.
- The files are at `https://dl.garam.sh/adam/<tag>/` and the image is `registry.garam.sh/adam:<tag>`. `SHA256SUMS` lists the files and is put last, after the image too, so a tag that has it is complete.
- **Nothing that is published is written over.** A run compares every file and the image with what is there, before it writes. Where one is another, it fails and changes nothing. What is there and the same stays, and only what is missing is put. The store itself refuses a file where one is by then. The registry refuses a tag that it has, whatever the push holds.
- A run that stopped is finished with "Re-run failed jobs" within 7 days, as long as GitHub keeps what it built. A new build may differ in its bytes, since the runner may have, and is then refused. The way on is a new tag.
- Just before it writes, the run checks that the tag still names its commit. That a tag is never moved is a rule of the repository's settings.
- A file has at most 100 MB, since each goes to the store in one request. A larger one fails the run before it writes.
- **A dry run** goes the same way to a store and a registry on the runner, signs with a key that it throws away, and gets no secret. Only the provenance is left out. It is a job of its own, without the right to sign as the workflow. Every pull request that changes the workflow, the `Makefile` or `packaging/` makes one. `workflow_dispatch` starts one by hand once the workflow is on `main`, since GitHub looks for it on the default branch.
- The job that publishes builds nothing and has all the rights: it alone gets the secrets, and signs. The jobs that build use no cache of earlier runs.
- cosign signs `SHA256SUMS` and the digest of the image as the workflow, with no key to keep, and GitHub holds the provenance of each file. A person checks a download so, and the image by `cosign verify` with the same two options:

  ```sh
  curl --fail --remote-name-all "https://dl.garam.sh/adam/<tag>/"{SHA256SUMS,SHA256SUMS.sigstore.json}
  cosign verify-blob --bundle SHA256SUMS.sigstore.json \
    --certificate-identity https://github.com/garamsh/adam/.github/workflows/release.yml@refs/tags/<tag> \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
  sha256sum --check --ignore-missing SHA256SUMS
  gh attestation verify <file> --repo garamsh/adam \
    --signer-workflow garamsh/adam/.github/workflows/release.yml --source-ref refs/tags/<tag>
  ```

- The signature proves that `release.yml`, as it was at that tag of this repository, signed these files. It does not prove that the commit passed the checks on `dev`, nor that the tag was never moved.
- The provenance names the run and the commit that a file came from. The job that attests it got the file from the jobs before it and did not build it. The image has none.

- A release, whose tag has no `-dev.` or `-rc.`, is published as a pre-release is.
- **No package has an OpenPGP signature.** cosign and the provenance cover each file and the image. A repository for apt or dnf is checked by an OpenPGP signature, so one is needed before the first such repository is opened. v0.1.0 has none.

## Rationale

- [ADR 0028](adr/0028-v0-1-0-waits-for-neither-7-days-of-a-bot-nor-an-openpgp-signature.md): why no package has an OpenPGP signature.

## Open questions

- Which tool makes the package repositories is chosen together with garam.
