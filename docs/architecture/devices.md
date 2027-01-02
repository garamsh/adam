# Devices

Governs devices, their kinds, the connections that join them and the numbers the core gives them.

**This describes v0.1.0.** From v0.2.0 on the packages start the core that speaks [the Link contract](link.md), which replaces what is said here about the plugin contract. This is the accepted design of Adam. [Order](order.md#what-v010-builds) says which part of it v0.1.0 builds. The messages are defined in `contract/proto/`. [The Link contract](link.md) replaces the one by which a device is registered here. Built so far is the receiver's check, in `old/sdk` for Rust and in `sdk/go`.

## Current decisions

### Connections

- A **connection** is the plugin that joins something outside: a MICA computer, the PC sandbox, a phone, a robot, another VM. A host can be one too, for [devices of its own](body-contract.md#attaching-a-device). Each keeps its own protocol. None has to know Adam, and the core knows none of them.
- A connection carries that thing's observations, actions, results and stop together, because they belong together and end together.

### Registration

A connection registers a **unit** (one computer, one phone, one arm) with all its devices at once, so a brain never sees a pointer without its screen. It registers the unit with the identity of the thing behind it, such as a serial number, to which [approvals](core.md#asking-a-person), [`contained`](core.md#lasting-actions) and the [asking for open actions](core.md#open-actions-after-a-loss) are bound. A thing whose memory of past actions is on a disk has an identity of two parts: its own, such as a computer's UID, and a random mark that the connection makes once and keeps on the same disk. A computer that gets a new disk under its old UID so has another identity. Two identities are the same when both parts are. A thing without one of its own, such as a person's own folder, still gives the mark, so that its open actions can be asked for; it is never contained. A thing without such a memory gives no mark, and none of its ends can be looked up. The identity is the connection's own word: it protects against a swap, not against a hostile connection. For each device it gives:

- a name that does not change, under the connection's own name in the body's spec (`desk.monitor`); a connection cannot take a name outside its own;
- the kind and its exact version, major and minor, and the values the kind leaves open: size, format, rate, units, ranges;
- its limits, and any action it declares [lasting](core.md#lasting-actions) beyond what the kind says;
- what it is seen on: a pointer names its monitor, so a click can name the picture it was decided from.

All devices of a connection go to the brain of its [route](core.md#routes-and-checkers). Parts that several brains hold separately are registered by a connection each.

A unit that registers again replaces all its devices, and each gets a new number. So taking one sensor out of a unit cuts off the [outputs that flow](core.md#an-output-that-flows) to its other devices.

### Numbers

- The core answers a registration with a number for each device. A brain gets the list, and every change of it, as a state stream, and sends to a number.
- A number belongs to one run of the core and is never given out twice. An action's envelope carries the run id, and the core refuses another run's. A device taken out and put back gets a new one, and an action to an old number is refused as `gone`.
- Configuration, routes, approvals and the journal use the name, never the number. An approval is also bound to the unit's identity.

### Kinds

A kind is a small package: the messages, units and ranges, the delivery class of each stream, what halt and neutral mean, the ends an action can have, and a test suite with a fake. For each action type it says whether it is lasting (`always`, `never` or `unless contained`), whether it needs an observation, whether it needs no hold (`recall`, reading a file), whether it is [safe to repeat](#safe-to-repeat), and whether its end can be [looked up by the repeat key](core.md#open-actions-after-a-loss). For an action type that is an [output that flows](core.md#an-output-that-flows) it says that it takes pieces, what a piece holds and the unit its position is counted in, such as samples or targets. It says how it shows that a new action has the same target as an approved one. Its name holds its owner's domain and its major version with the stage: `adam.garam.sh/command/v1beta1`.

The kind says all of this in options on its messages (`contract/proto/adam/kind/`). Its package is the set of descriptors of its messages, as protobuf serializes it, and its digest is the SHA-256 of those bytes. The packages of the common kinds are in `contract/proto/kindpkg/`; the package of another comes with the body's spec. So the core reads the rules of a kind it has never seen.

**A package with a rule that its reader does not know is refused**, by the core and by both SDKs. The rules are the four messages `KindRule`, `ActionRule`, `StreamRule` and `FieldRule`. A field in one of them that is not known counts, and so does a value of an enum, at any depth. The refusal names the rule and the number. Were it read without the rule, a kind would rely on something that nobody holds. So a later release puts what is new into one of the four messages, and never into an option of its own, which an older reader does not see.

- A kind has a major and a minor version, and CI holds the minors of a major compatible. A core holds one minor of each major, that of its release or the one in the spec, and refuses a registration of another with the reason. A brain made for another minor is given the device all the same, and reads the version in the list.
- A brain sends only what the version a device registered knows.
- An unknown field is ignored in an observation and refused in an action, by checkers and receivers alike.

- The **common kinds** are Adam's: `text`, `monitor`, `pointer`, `keyboard`, `touch`, `speaker`, `microphone`, `elements`, `command`, `files`, `memory`, `tools`, `skills`. A `tools` device is one [tool server](brain.md#tool-servers): its list of tools is a state stream, and `call` is its one action. A `skills` device is one source of skills, texts that say how a piece of work is done: its list is a state stream, and `read`, which changes nothing and needs no hold, is its one action. Nothing of a kind makes a text an instruction: [what the spec trusts](link.md) does.
- Anyone else defines a kind under their own domain (`acme.example/arm`) and ships its messages and suite with it. Nothing is asked of Adam. When two unrelated makers use one, it is looked at for the common set.
- A kind stays an alpha until its suite has passed on two devices that differ in nature. Only then can it be a beta, and `v1` from 1.0.0 ([how the contracts change](compatibility.md#how-the-contracts-change)). [Compatibility](compatibility.md#two-devices-for-each-kind) names them.

#### Sound

The kinds `speaker` and `microphone` are named from the brain's side: it makes sound with a `speaker` and hears with a `microphone`. So the connection of a MICA computer registers what programs there play, MICA's `speaker`, as a `microphone`, and what programs there hear, MICA's `microphone`, as a `speaker`.

- Sound is samples of signed 16 bits, uncompressed. A position counts samples of one channel.
- A `speaker` says which formats it plays, and takes `play`, an [output that flows](core.md#an-output-that-flows). Plays are heard one after another. The position in an end is what was heard.
- A `microphone` says in which one format it hears, and has a stream and no action. Whoever attaches it decides when it hears.

They follow MICA's [sound devices](https://github.com/garamsh/mica/blob/33cbaca5/lib/computerapi/proto/mica) and differ in these points:

| MICA | Adam | Because |
|---|---|---|
| the position, the last piece and what was heard are fields of the device | they are fields of a piece, a report and an end | the core and the receiver check them for every kind, and read nothing of a kind's messages |
| the limit ahead is in the device's description | it is one of the [limits a device declares](#limits-a-device-declares) | the core enforces it for every kind |
| a client that hears chooses one of several formats | a `microphone` has one | the core passes a stream on as it came and does not tell the connection who reads it. The connection chooses |
| hearing begins when a client acquires the device | it begins when the device is registered | for the same reason |
| | an output without a new piece is silent and waits | a brain makes speech in bursts, and silence moves nothing |

#### A screen

A computer's screen is three devices: a `monitor`, and a `pointer` and a `keyboard` that are seen on it. The brain sees only the monitor, and every position is a pixel of a picture of it.

- A `monitor` has one stream, `picture`, of the class state, and no action. Each picture is whole, in a [slot of shared memory](core.md#large-data). A device on which others are seen has one stream, since an action names its observation by a number alone.
- An action with a position names the picture it was decided from, and is refused when that is of an earlier generation. Time alone makes no picture old. A click can also name a part that has to be as it was. Keys go to what has the focus, so they need no picture, and one that is named counts all the same.
- **A person who uses the computer has the devices at once.** What the brain held goes up, what runs ends, and every action is refused until the person lets go. The state of the pointer and of the keyboard says so.
- Halt and neutral let all buttons and keys go. The pictures go on.

No connection has these kinds yet. The fake screen of `tests/conformance` passes their suites. [ADR 0026](adr/0026-a-picture-stays-in-shared-memory-and-is-lent-to-one-reader-at-a-time-by-the-core.md) says where they differ from MICA's devices.

#### Sight

None of this is built. It says how it would attach, so that the contracts leave room for it. No message is defined before a real device needs one.

- **A camera** is a device that a host [attaches](body-contract.md#attaching-a-device) beside the microphone, of a common kind of its own, `camera`. It has one stream of pictures and no action. The stream is of the class state, so a slow brain gets the newest picture. Over a network each picture is a compressed image inside the event, below the limit of 9 MiB. On one machine it is a [slot of shared memory](core.md#large-data), as for a `monitor`. It is not a `monitor`, since nothing is clicked in it and no pointer is seen on it.
- **A picture that a person sends** needs nothing new. It is data beside the text of an input, with its media type, and comes with the words that belong to it.
- **A sense that a brain cannot take can be turned into text by an optional part.** It is a plugin that the spec puts on a route, as it puts a checker there, but for what flows in: it reads the stream of the device, and the brain gets a device of the kind `text` in its place. The kind has no stream yet, only the action `say`, and gets one in a later minor. What it writes is trusted no more than what it read. A brain that can use the device itself gets it directly, and the part is left out of the spec. With [the Link contract](link.md#what-a-part-says-of-itself) it is a part that uses the one device and gives the other.

#### Safe to repeat

An action type is safe to repeat when a second run leaves the same state as one run and does nothing else outside. Without the mark it is not, and the core [writes its intent down](core.md#what-stays-in-the-core-on-every-route) before it is sent.

- Safe: a read, a look, a pointer moved to a position, and a write or removal in `files`.
- Not safe: a command, a click, a key, a `call` of a tool server.
- A write in `files` names the digest of the content it replaces, or `absent` when no file may be there, and the digest of the content it wants. The receiver changes the file only from the first to the second, and answers `done` when the second is already there. A removal names the digest of what it removes, and is `done` when nothing is there. This is what makes them safe.

What makes a kind strong, though the core reads none of it:

1. At registration the core compares the message definitions by digest with the package of exactly that version, and refuses values with a field that the kind does not have. It does not hold them to the ranges that the kind gives. A mismatch, or an unknown kind with no package in the body's spec, is refused with the reason.
2. A brain states the kinds and versions it can use, and is not given a device it cannot.
3. The receiver checks every action, in the SDK's code made from the kind, before the connection's own code runs: form, ranges, expiry, whether an observation that the action type needs is named, and whether it is still the present one. The SDK is the only supported way to receive, and the suite sends malformed, late and stale actions to prove it.
4. Anyone can run the suite against their device or brain, with no account and no hardware for the fakes.

### Limits a device declares

Its connection, or the thing itself, enforces them:

- the longest time without a fresh command while it moves. For an [output that flows](core.md#an-output-that-flows) it counts from the moment the device has nothing left to apply, and not after the last piece. When it is over, the output ends `failed` with its position. A device without this limit, such as a speaker, is silent and waits;
- how far ahead it takes the pieces of an output, in the unit of its kind;
- what it does then, one text for the whole device in the words of its kind: hold, zero, or a named safe state. A kind whose values differ in this says so in the values of the device;
- whether it must be re-armed afterwards.

A brain that hangs is caught by this, not only one that dies. What stops a machine whose program died is said in [moving.md](moving.md#when-the-program-dies).

## Rationale

- [ADR 0006](adr/0006-devices-register-by-kind-a-connection-translates-and-numbers-live-for-one-run.md): connections, registration, numbers, and why Adam's kinds and MICA's devices are defined twice.
- [ADR 0011](adr/0011-a-device-kind-is-a-package-with-a-suite-proven-on-two-devices.md): what a kind is and what hardens it.
- [ADR 0003](adr/0003-one-brain-holds-a-device.md): holding and limits.
- [ADR 0021](adr/0021-an-output-that-flows-is-one-action-that-takes-pieces.md): what a kind and a device say of an output that flows.
- [ADR 0022](adr/0022-a-host-attaches-its-devices-as-a-connection-over-two-calls.md): a device that a host attaches.

## Open questions

None. [moving.md](moving.md#who-does-what) says which rates stay in the thing itself.
