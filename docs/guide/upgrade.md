# Move from v0.1 to v0.2

What a person who uses v0.1.0 has to do for the next version, v0.2.0: a host, who makes a part and who runs a body.

v0.2.0 is not released, and its body does not run yet: the core does not speak [the Link contract](../architecture/link.md) that its parts speak. Until then the [guides](run.md) and what runs are those of v0.1.

## For everyone

- A body of v0.1 is begun anew ([ADR 0032](../architecture/adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md)). Nothing of it is taken over: no conversation, no memory of a brain, no record of what was done. Keep what you need from it before you stop it.
- No release has both. A part of v0.1 does not attach to a body of v0.2.
- The names of the contracts of v0.1.0 hold within v0.1 alone, so [pin the exact release](../architecture/compatibility.md#how-the-contracts-change).

## For a host

- [The Body contract](../architecture/body-contract.md) stays.
- The messages of the common kinds, which its events carry, have a new version:

| Kind | v0.1 | v0.2 |
|---|---|---|
| `command`, `files`, `text` | `v1beta1` | `v1beta2` |
| `keyboard`, `microphone`, `monitor`, `pointer`, `speaker`, `tools` | `v1alpha1` | `v1alpha2` |

- The events of the use of a model, `ModelUsed`, do not come from a body whose parts speak the Link contract. A host that counts cost from them has no count there. The text brain writes the tokens of each call to its own log.

## For who makes a part

- Every part is written again or built with a new SDK. A part that names no message of the contract, only the types of its SDK, keeps those parts of its code.
- The new contract is [the Link contract](../architecture/link.md). It has no roles: a part says which devices it gives and which kinds it uses.
- A part is started with one `Start` message, which has its name, its settings and its endpoints.
- The SDK in Rust (`sdk/rust`) speaks Link for a part that gives devices and for one that uses them, not yet for one that does both.
- The SDK in Go (`sdk/go`) speaks the contract of v0.1 only.
- `adam-conformance` checks parts of the contract of v0.1 only.
- `adam.link` is an alpha: it may change in any way until [three things have attached to it](../architecture/compatibility.md#when-the-contracts-settle).

## For who runs a body

- Begin a new body, as above. The guide for it comes with the release.
- The text brain of v0.2 takes `instructions`, `models` and `limits` in its settings, under the names that they have today, and refuses a setting whose name it does not know.
- A tool of a tool server is named by the part's name in the spec and the tool's name. In v0.1 the name that the server says of itself comes first, so instructions that name a tool may need the new name.
