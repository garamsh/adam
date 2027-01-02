# ADR 0033: An action that never started is told apart, and what moves needs a guard

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Two questions had no clear answer in the contracts of v0.1.0. May the same thing be asked for again? The answer was spread over refusals, ends and reasons. And what stops a motor when the program that drives it dies? The software of a dead program promises nothing, and Linux does not either: the documentation of the [GPIO lines](https://docs.kernel.org/userspace-api/gpio/gpio-v2-get-line-ioctl.html) leaves open what a line does after it is let go, and drivers differ.

### Options rejected

| Option | Why not |
|---|---|
| A moving device without a guard moves, with a warning | nobody reads the warning at the moment the program dies |
| It is not registered at all | its state can be read safely, and a person sees why it does not move |
| A small process beside the part sends the pulse that keeps the motor on | it goes on when the work hangs, and stops with the kernel |
| The pins fall back by themselves | they do on some kernels and stay on others |

## Decision

1. **`NotStarted` is a promise and a word of its own**: nothing happened under this sending, and the same may be sent again. Everything else is an end of something that had begun: done, failed, stopped, or nobody can tell.
2. **What nobody can tell is never guessed.** The zero of each enum is the careful value. A reason that the part does not know stays empty.
3. **`READY` without a memory of past actions is a promise too**: nothing that was started before goes on. Who drives a thing that outlives the program stops it, and hears it say so, first.
4. **A device says within which time it is safe when its program or its machine dies, and what does it**: a time limit in the device that was read back in this session, a circuit that takes its power, or the watchdog of its own chip. What needs the kernel does not count.
5. **An action whose kind says that it moves something does not start on a device without such a guard.** The device registers and can be read. The spec can open a single device by its name.
6. **A halt is never refused**, and its answer names the actions and the devices that did not confirm.

None of this protects people. A machine that can hurt someone needs a switch that cuts its power.

## Consequences

- A brain asks one question before it sends again.
- A maker has to turn on the time limit of a motor, which can be off as shipped ([XL330](https://emanual.robotis.com/docs/en/dxl/x/xl330-m288/), "Bus Watchdog"), or build a circuit.
- The core cannot check a circuit. It relies on the word of who built it.

## Signs the decision was wrong

- Makers open every device in the spec because their guards are not recognized.
- A thing says `NotStarted` and had moved.
