# ADR 0006: Devices register by kind, a connection translates, and numbers live for one run

> Status: accepted; one device can be registered anew alone, and what a thing remembers is named by a mark of the core ([ADR 0032](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md))
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A body's outputs and inputs belong to things of different makers: a MICA computer, a sandbox on the PC, a phone, a robot, another VM. Each has its own protocol and its own releases. A brain needs one meaning for a screen or a pointer whatever stands behind it, and a core that knows no thing has to route to all of them. The owner decided on 2026-12-22.

### Options rejected

| Option | Why not |
|---|---|
| Outputs by protocol in the core | the core would grow with every new thing |
| MICA's Computer contract as Adam's | phones and robots would have to look like MICA, and Adam would treat them as odd computers |
| Kinds and devices defined once, owned by one project | MICA would follow an AI project's releases, or Adam's meaning of a device would be MICA's |
| A core that carries any event with no kinds | nothing would be refused before it reached a device, and each brain would need code for each device |
| Numbers as lasting names | after a replug an old action could reach another device |
| A number without the run id | after a restart an old action could match a new number |
| The MICA connection holding whatever credential its user has | a fault in it would open every computer of that user, in any role |

## Decision

A connection plugin joins each thing, in that thing's own protocol, and registers one unit with all its devices at once, each with a name, a kind and version, and its limits. Adam knows devices by their kind. The core gives each device a number that belongs to one run of the core and is never given out twice. Configuration, routes, approvals and the journal use the name. An action's envelope carries the run id, and the core refuses another run's. The unit is registered with the identity of the thing behind it, and an approval and `contained` are bound to that too. Identity is the connection's own word: it protects against a swap, not against a hostile connection.

The MICA connection gets a credential, or on one host a socket of its own, that opens only the computers its spec names, in the role agent only.

Adam's kinds and MICA's devices are two sets of messages. Three rules keep the price low:

- Both use the same outside standards (pixels of a named picture, evdev key codes with the text beside them, nanoseconds, PCM), so translating is renaming.
- Frames are not copied: the MICA connection passes on the descriptors of MICA's sealed, read-only slots. This holds for a format the kind lists; otherwise the connection writes into slots of its own.
- Drift is caught in this repository, since MICA knows nothing of Adam: the connection's tests run the suites of the kinds through the real connection against MICA's published fake, for the pinned MICA release and every night for its latest.

## Consequences

- The core knows no MICA, screen or robot, and a new thing needs a connection, not a change to the core.
- A second set of messages and a translation have to be kept.
- The MICA connection is one more process on the path, expected to add about 10 µs each way; it is measured in [step 4](../order.md#the-steps).
- An action to an old number is refused as `gone`.
- A brain has to know a kind to use it.

## Signs the decision was wrong

- The measured cost of the connection puts the whole path over its target.
- The nightly run shows the two sets of messages drifting apart often.
- A MICA frame format in common use is in no kind, so frames are copied as a rule.
