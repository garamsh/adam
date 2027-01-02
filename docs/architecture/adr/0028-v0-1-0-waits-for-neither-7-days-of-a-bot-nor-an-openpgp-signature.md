# ADR 0028: v0.1.0 waits for neither 7 days of a bot nor an OpenPGP signature, and its long run takes hours

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Three conditions stood between what is built and v0.1.0: a [stability test](../failure.md#what-has-to-pass) of 72 h, another in which a real bot works for 7 days, and packages signed with an OpenPGP key of the project.

- The long run stops and starts the body every hour, so memory and open files show within an hour what they show in 72. Only what stays on the disk adds up, and that depends on the time for which things are kept. As it was written, the row could not pass: what a body kept grew with each command for 7 days.
- One bot uses v0.1.0, made to try it. No other bot moves before the [comparison](../comparison.md#the-rule) is passed ([ADR 0024](0024-the-comparison-and-the-move-of-the-bots-are-no-part-of-v0-1-0.md)).
- cosign signs `SHA256SUMS` and the image, and GitHub holds the provenance of each file, so every file and the image are covered. apt and dnf check an OpenPGP signature for a package repository, and v0.1.0 has none.

| Option | Why not |
|---|---|
| The long run of 72 h on a machine of our own | 71 of its hours show nothing that the first does not, and what the disk does shows in hours once the time kept is short |
| v0.1.0 waits for the 7 days of the bot | the release waits a week or more to protect one bot that is there for the trial |
| Dropping the 7 days | other bots would move with no bot having worked for long with a real model |
| An OpenPGP key now | a key to keep and rotate, which nothing that is published would be checked against |

## Decision

1. **The long run takes hours.** It makes the time for which finished commands and calls are kept short and runs for several times as long, in one job of CI.
2. **The 7 days of a real bot do not block v0.1.0.** Before the release one bot on Kubernetes (k3s) works on Adam by commands and files, and the setting takes it back. Its 7 days go on after the release, and what they find is mended in v0.1.1. They still block the move of any other bot.
3. **v0.1.0 needs no OpenPGP signature.** A package repository for apt and dnf needs one, and it is made before the first such repository is opened.

## Consequences

- The release needs no machine of our own and no key of our own.
- v0.1.0 is released without knowing whether a real bot works on it for a week without a person.
- What only days bring, such as a clock that is set or a certificate that ends, is not met before the release.
- A person who checks who made a download needs cosign or `gh`. The package managers check nothing of it.

## Signs the decision was wrong

- The 7 days find a fault that loses work or does it twice.
- A body that passed the long run fills its disk, or grows in memory or open files, over days.
- People who take the packages ask for a signature that their package manager checks.
