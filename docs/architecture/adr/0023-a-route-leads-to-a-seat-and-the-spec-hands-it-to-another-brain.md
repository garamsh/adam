# ADR 0023: A route leads to a seat, and the spec hands it to another brain

> Status: accepted; seats are replaced by what a part uses; the hand over by the spec stands ([ADR 0031](0031-the-core-knows-no-kind-and-a-part-says-only-what-it-gives-and-what-it-uses.md))
> Date: 2026-12-29

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

A body may have a brain for live sound and one for thought and tools, or one model that does both. Which of the two holds changes with the models on offer, and may change while the body runs. [ADR 0003](0003-one-brain-holds-a-device.md) says that one brain holds a device and that the holder or the host may hand it over. It does not say how the host does so, nor what becomes of an output that flows at that moment. A route named its brain, so moving a voice to another model meant changing each route, and the core started each connection again: a call lost its microphone.

### Options rejected

| Option | Why not |
|---|---|
| Two fixed parts, a fast and a deep brain, in the contract | a model that does both would have to be two plugins, and a body with three parts could not be said |
| The seats as names that the core knows | the core would do nothing with the knowledge. What a seat is for lies in the routes that lead to it |
| A call `HandOver` of the Body contract | who holds what would stand in two places, the spec and the calls after it, and a core that starts again would have to put them together |
| Only a changed `brain` in each route, without seats | several routes that belong together change one by one in the file, and one that was forgotten leaves the voice with a microphone and no speaker |
| The connection starts again for the other brain | the attachment of a host ends, commands lose their connection, and the pause is as long as a start |
| The other brain gets the devices at once | its first word is mixed with the last of the brain before, and two brains move one arm for a moment |
| Devices with new numbers for the other brain | a number names a device for one run, and the device is the same. A stream's last value and what runs are kept under it |

## Decision

1. **The spec names seats and says which brain has each.** A route leads to a seat or to a brain by its name. The core knows no seat by its name. One brain may have several seats, and a seat may be without a route.
2. **A changed spec is the hand over by the host.** Where the brain of a connection is another one and nothing else of the connection changed, the connection goes on running, and a host's stays attached.
3. **The devices keep their numbers and get a new epoch.** The connection is told with the same `Release` as when a brain dies, which also says that another brain has the devices now. So every output is cut off with its position and the reason "sender gone", also one whose last piece has come, which goes on to its end when a brain dies: the sound or the plan of the brain before must not go on beside that of the other. As after a death, what has not started is "not started", and the kind says what becomes of the rest.
4. **The other brain sees the devices at once and can use them once the connection has answered the release.** Until then they are not reachable. A connection that does not answer in 3 s hangs, as after a halt.
5. **An action stays with the brain that sent it.** Its output, its state and its end go to that brain, which can cancel it, though it does not hold the device any more.
6. **The other brain gets the last value of each state stream of its new devices**, after the list that names them, as a brain that starts does.
7. The hand over by the holder itself, `propose` and the end of approvals come with [step 10](../order.md#the-steps), where a brain first has someone to ask.

## Consequences

- The person's call goes on while another model takes the voice. The brain before knows from the position what was heard.
- The two brains share nothing but the body. What the new one has to know of the conversation is told to it by the host, or by the brain before through what it says and writes.
- The contract holds nothing of one model. How a model hears that it was interrupted, or makes speech and tool calls at once, is in its plugin.
- A sound is cut off in the middle of a word, though the brain before had sent all of it. Who wants it heard to its end hands over when the brain has heard of that end.
- A kind that goes neutral slowly delays the other brain by as much.

## Signs the decision was wrong

- Bodies hand a device back and forth often, and each time the host has to write a whole spec.
- Two brains need one device in the same second, as a voice that comments what another says.
- Plugins ask the core which seat they have, because they behave differently in each.
