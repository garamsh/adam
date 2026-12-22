# What a brain that is not an LLM asks of the contract

Records the requests of the lead of a brain project, given on 2026-12-22 and translated from Korean. These are judgement, not measurement. It is not kept current.

- **Decide first:** all input and output are events stamped with model time. A step is something an adapter makes by grouping events.
- **Input:** (time, channel id, value or small array). Each channel declares its type, range, unit, highest rate and latency limit. Screen and sound send only what changed, also at lower resolution or rate. Starting values: 10 to 20 ms for motors, around 100 ms for screen and clicks. Jitter matters more than the mean. Keep the time something happened apart from the time it arrived.
- **Output:** a stream of timed output events that can express one or a bundle. Keep discrete and continuous apart; for a continuous value each channel says whether it holds or goes to zero when no new value comes. No output is normal, and the body does not wait for the brain. What was executed, refused or clipped comes back as input.
- **Training:** reward is a separate timed channel (late, absent, several kinds). Keep terminated apart from truncated. Seeded reset, one step at a time, fast, determinism required. Only a body that can rewind declares it. Tens to hundreds of isolated brain and body pairs. For one brain with several bodies, only the body id goes into the contract. Records: step count, model time, wall clock, task id, body id.
- **State:** an opaque blob whose size changes; its version is the brain's business. Stop at an event boundary, save atomically, together with model time, randomness, unprocessed events and body state. On resume, check that the channel list and body version are the same and how long it was stopped. Also report the brain's memory and compute limits and their changes.
- **What would block it:** fixed text or tokens, one answer per request, a fixed step, a fixed number of channels, wall clock only, separate training and running modes.
- **What is missing:** marking order and loss; dropping, merging or piling up when slow; channels attaching and detaching while running; feedback of its own output; a full record. Safety limits and emergency stop belong to the body.

Added on 2026-12-22: the owner [decided](../adr/0010-adam-trains-nothing-and-v1-covers-a-pc-agent.md) that training happens outside Adam. Read the training item above only as a reference for an outside system that attaches by the public contracts.
