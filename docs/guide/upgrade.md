# Move from v0.1 to v0.2

What a person who uses v0.1.0 has to do for the next version, v0.2.0: a host, who makes a part and who runs a body.

v0.2.0 is not released. The guides [to run a body](run.md) and [to make a part](plugin.md) are for it; for v0.1 read them at the tag `v0.1.0`.

## For everyone

- A body of v0.1 is begun anew ([ADR 0032](../architecture/adr/0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md)). Nothing of it is taken over: no conversation, no memory of a brain, no record of what was done. Keep what you need from it before you stop it.
- No release has both. A part of v0.1 does not attach to a body of v0.2.
- The names of the contracts of v0.1.0 hold within v0.1 alone, so [pin the exact release](../architecture/compatibility.md#how-the-contracts-change).

## Not in v0.2.0

- A part outside the body that attaches over the network. The calls that did it, `Attach` and `AttachHalts`, are gone from the Body contract.
- TCP with TLS, and rights for each caller. The Body contract is served on a Unix socket to the core's own user.
- The voice brain.
- Making a part in Go.
- Tool servers that speak over stdio.
- Giving a picture that is attached to a text to the model.
- `ModelUsed`, the events of the use of a model. A host that counts cost from them has no count. The text brain writes the tokens of each call to its own log.

## For a host

- [The Body contract](../architecture/body-contract.md) keeps its service and method names, and a field that stays keeps its number and type, so the calls of a client of v0.1.0 are understood. `Forget` means what it means in v0.1.0, and `GetStatus` names the units and the plugins.
- Code that is made anew from the contract changes its imports: what the Body contract took from `adam.plugin` is in `adam.body.v1beta1` now (`Input`, `HostSaid`, `HostCancel`, `BodyHalted`, `LateAnswer`, `NotStarted`, `BrainSettings`, `Model`, `ModelPrice`, `TaskLimits`, `Reach`), and its texts are those of `adam.text.v1beta2`.
- Gone from it:

| v0.1 | In v0.2 |
|---|---|
| `Attach`, `AttachHalts` and their messages | nothing |
| `Spec.host_connections`, `Plugin.checker` | nothing |
| `Status.brains`, and the events of a brain's state | `Status.idle` |
| the events of a stream and of the output of an action | nothing |
| `ActionContent.observation`, `Device.seen_on`, `DeviceLimits.neutral` | nothing |
| `BodyHalted.by` and `reason`, `LateAnswer.running` and `Running` | nothing |
| `Grants`, `Grant`, `Right` | nothing |
| `GetInfoResponse.kinds` | nothing: the core brings no kind; `Status.units` names the devices and their kinds |
| `CancelRequest.reason`, and the events `action_learned`, `model_used` and `plugin` | nothing in v0.2.0; `Status.plugins` says how the plugins are |

- `Said` comes for what a brain says to the part that `host.from` names, a part that runs `adam-host` and that the brain uses. Without `host.from` there is no `Said`.
- The messages of the common kinds, which its events carry, have a new version:

| Kind | v0.1 | v0.2 |
|---|---|---|
| `command`, `files`, `text` | `v1beta1` | `v1beta2` |
| `keyboard`, `microphone`, `monitor`, `pointer`, `speaker`, `tools` | `v1alpha1` | `v1alpha2` |

## For who makes a part

- Every part is written again or built with a new SDK. A part that names no message of the contract, only the types of its SDK, keeps those parts of its code.
- The new contract is [the Link contract](../architecture/link.md). It has no roles: a part says which devices it gives and which kinds it uses.
- A part is started with one `Start` message, which has its name, its settings and its endpoints.
- The SDK in Rust (`sdk/rust`) speaks Link for a part that gives devices and for one that uses them, not yet for one that does both.
- There is no SDK in Go yet: `sdk/go` has the Go types of the contracts alone.
- `adam-conformance` checks the Link contract, not a part of v0.1. [Write and attach a part of your own](plugin.md) goes through it.
- `adam.link` is an alpha: it may change in any way until [three things have attached to it](../architecture/compatibility.md#when-the-contracts-settle).

## For who runs a body

- Begin a new body, as above, in a new folder. In the folder of a v0.1 body, the core does not start, says why and touches nothing. [Run an agent on a PC](run.md) begins one.
- The spec has a new form, and the old one is refused with a sentence that says what to write:

| v0.1 | v0.2 |
|---|---|
| `routes` | `uses` of the part that uses another, and `host.to` for the part that the host talks with |
| `trusted_sources` of a route from the host | `host.trusted_sources` |
| `brain: {key, settings}` | `remembers`, `key` and `settings` on the plugin itself |
| `connection: {...}` | its fields on the plugin itself |
| `seats` | the part itself, under `uses` and in `host.to` |
| `host_connections`, `memory`, a `checker` | not in this version |

- The text brain of v0.2 takes `instructions`, `models`, `limits`, `results_folder`, `base_url` and `parts_wait_ms` in its settings, and refuses a setting whose name it does not know. Write each name with underscores, as in `window_tokens` and `max_cost_microusd`, and each number as a number: the forms `windowTokens` and `"200000"`, which v0.1 also took, are refused.
- A tool of a tool server is named by the part's name in the spec and the tool's name. In v0.1 the name that the server says of itself comes first, so instructions that name a tool may need the new name.
