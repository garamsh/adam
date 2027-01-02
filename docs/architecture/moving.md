# What moves

Governs how Adam drives motors and other things that move: who closes which loop, how fast values pass the core, and what stops a thing when its program dies.

Nothing described here is built.

## Current decisions

### Who does what

| Layer | How often | In Adam |
|---|---|---|
| deciding what to do | every few seconds | a brain |
| a model that moves | some 50 to 200 values a second | a part that holds the arm |
| control: read the sensors, correct the motors | 100 to 1,000 a second | a **control part**, inside itself |
| the current of a motor | above 10,000 a second | the motor's own chip |

- **The core never stands inside a control loop.** A control part holds its sensors and motors together and runs by itself. It gives an arm.
- **Values of joints pass the core up to 200 times a second.** So a stop, holding and the journal work for them as for anything else. Between 200 and 1,000 nothing is promised: a model sends several steps in one piece, and a new piece takes the place of all steps from its first on.
- There is no faster way beside the core. What delays a value on a busy machine is the wait for a processor, and shared memory waits for it too.
- What moves together is one device, and one piece has the values of all its joints. What moves alone is a device of its own.
- **One part owns a line.** A motor speaks its maker's protocol and knows nothing of Adam. An end switch stops the motor inside that part, or better in the motor's driver.
- A board may drive pins and buses directly. A chip between is worth it for a bare motor that needs a fast loop, for one without a time limit, or over a distance.
- Adam requires no real-time kernel. A control part or its robot may.

### Values that are late or wrong

The control part or the chip guards, not the brain.

| What | What happens |
|---|---|
| no new value for the time the device named | it stops, and the action fails with how far it got |
| a value decided from something too old | left out |
| too far or too fast | followed at the speed that is allowed |
| not a number, outside the range, or an unknown field | the action fails and the device stops |

What gets to the right place slowly is limited. What has no meaning ends the action, or the fault of a model would stay hidden.

### When the program dies

- **A pin does not turn itself off.** What it does after its program ended differs by kernel and driver.
- So each device that moves names its [guard](link.md#an-action) and the time within which that works.

| Guard | Who makes sure |
|---|---|
| the time limit of the device itself | the part reads it back in this session |
| a circuit that takes the power when the pulses end | who built it, by the spec |
| the watchdog of the chip that runs the program | the maker of the chip's program |

- Without one the device registers and can be read, and an action is `NotStarted` unless its kind says that it needs no guard. The spec can open a device by its name.
- The pulse, and the word that feeds a motor's time limit, come from the loop that does the work.
- A part that starts stops every motor, hears each say so, and registers after that.
- What the safe state is, is the kind's word. To take the force away is not safe for an arm that falls.
- **None of this protects people.** A machine that can hurt someone needs a switch that cuts its power.

### A robot that runs ROS 2

It is one part, which hands goals to the robot's own controllers. Two promises need care there: a cancel can be refused, so the part then turns the controller off or names the device as not confirmed; and a goal goes on when its sender dies, so a guard is needed on the robot's side. That part lives outside this repository, and so do a maker's kinds and protocols.

## Rationale

- [ADR 0033](adr/0033-an-action-that-never-started-is-told-apart-and-what-moves-needs-a-guard.md): guards.
- [ADR 0031](adr/0031-the-core-knows-no-kind-and-a-part-says-only-what-it-gives-and-what-it-uses.md): models that use each other.
- [The prototype](evidence/link-prototype.md): the delay of values and a killed program.

## Open questions

- Every number comes from a PC and from motors made up in software. Real motors and boards have not been tried.
- The circuit for the pulse has not been built.
