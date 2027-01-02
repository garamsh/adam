# The prototype of the Link contract

What a throwaway prototype of [the Link contract](../link.md) showed, measured on 2027-01-02. Its code is not in this repository. It is not kept current.

## What was built

A core without checkers, boxes and spec files, a brain that asks a model API, commands, a serial line, the piece for a chip, and a part for seven motors on a CAN line. Release builds optimized for size, with link-time optimization and `panic = "abort"`, linked statically with musl where nothing else is said.

Machine: a PC with Linux on x86-64, which other jobs used at the same time. The chip ran in QEMU's `mps2-an385` (Cortex-M3). The arm64 program ran in `qemu-aarch64`. The motors and the CAN line were software (`vcan`). Nothing ran on a real board, chip or motor.

## Size

| Program, x86-64 | Bytes |
|---|---|
| the core alone: deciding, disk, queues | 636,152 |
| with pieces | 638,296 |
| with a brain's memory | 662,936 |
| with pieces and the serial line | 704,376 |
| with commands | 743,928 |
| with the brain (HTTPS, memory) | 1,954,800 |
| all of these and a chat | 2,128,528 |
| all, with GPIO, I2C, SPI, CAN and RS-485 | 2,188,272 |
| the last, arm64 | 1,853,960 |

- Several users, holding and `under` cannot be left out. The same program before them had 2,091,824 bytes, so they cost at most 36,704.
- Memory: 1,912 KiB idle. At most 2.5 MB at work, measured on an earlier state of the code.
- What the parts of today add, linked with glibc: SQLite 1.10 MB and 1.9 MB of memory; `prost-reflect` with one kind 0.44 MB and 1.1 MB; a bare gRPC server 0.41 MB and 0.6 MB.

| The piece on a chip | `thumbv7m` | `thumbv6m` |
|---|---|---|
| flash, bytes | 13,316 | 14,512 |
| memory with the deepest stack, bytes | 5,256 | 5,092 |

## Delay of a value through the core

Sensor, core, model, core, motor, each a process, over Unix sockets, with 56 bytes for six joints. The model answers at once. Runs of 15 s, one each. Each cell is p50 / p99 / p99.9 / worst in ms, and the share of values that a newer one replaced before they were used.

| A second | Machine | One model | Replaced | Two models in a row | Replaced |
|---|---|---|---|---|---|
| 200 | other jobs on 26 to 61% of the processors | 0.06 / 1.5 / 2.9 / 6.0 | 0 | 0.08 / 1.7 / 2.7 / 3.1 | 1 of 2,999 |
| 200 | and four busy loops on the two processors used | 0.06 / 5.7 / 7.7 / 11 | 1% | 0.11 / 9.4 / 19 / 24 | 4% |
| 1,000 | as the first | 0.03 / 0.29 / 0.91 / 1.9 | 5% | 0.04 / 1.4 / 7.5 / 31 | 12% |
| 1,000 | as the second | 0.04 / 4.3 / 6.4 / 13 | 29% | 0.07 / 6.5 / 18 / 29 | 37% |

- Most of the 5% comes from the 1 ms timer of the benchmark.
- The prototype checks no values, asks no checker and keeps no events, so the difference to [the core of v0.1.0](../speed.md#the-core-as-built) says nothing of the design.

## Kills, cuts and losses

- The piece for the chip and the core in one program, over a line that lost or changed one byte in 500: all of 199 random runs ended right.
- The chip in QEMU: a cut line, a new start of the chip and of the core, another core and back, a core that lost its disk. All ended right.
- The part for the motors killed with `SIGKILL`: all seven stopped by their own time limit of 100 ms, 101 ms later. Six runs of six.
- Three models that use each other, with kinds the core had never seen: joining, holding, a stop that reaches the arm through `under`, the death of each, late values of the holder before. All passed.

## What it found wrong in its own first drafts

| Found | Changed to |
|---|---|
| a part started anew said "stopped" of a motor that ran on | `READY` without a memory is a promise, kept by stopping first |
| a chip that had been on another core could say "not started" of an action it had done | the core gives a new mark whenever it does not know the one it hears |
| a model started anew sent pieces to the action of the one before | pieces pass only under the epoch of their action |
| a part guessed why a motor was off | the reason stays empty |
| the number of an event meant nothing behind the next model | the time at which it was seen |

## What it does not say

Approvals and trust across parts, the refusal of a circle, a kind's package sent over the link, and pools were designed and not tried. GPIO, I2C, SPI and RS-485 were compiled and not run. The runs in QEMU were made before the last changes of the contract; the same code ran again in one program after them.
