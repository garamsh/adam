# ADR 0019: On a PC each body has a sluice of its own

> Status: accepted
> Date: 2026-12-27

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

[ADR 0012](0012-sluice-is-the-door-of-each-box-we-close.md) has one sluice process for each product on a machine. On a PC each body has a launcher of its own, and the launcher writes sluice's table: the boxes, their hosts and their sealed secrets. sluice takes the table only as a whole. With two bodies on one PC, the launcher that writes last would delete the boxes of the other, unless each knew the boxes and secrets of both.

### Options rejected

| Option | Why not |
|---|---|
| One sluice for all bodies of a PC, written by each launcher | one body deletes the boxes of another, or has to know its secrets |
| One sluice for all bodies of a PC, with a process between that joins their tables | one more program that has to run and be watched, and it would hold the secrets of all bodies |
| A sluice that takes a part of a table | the parts would need owners and rights in sluice, for a case that only a PC has |
| One sluice for each box | as in ADR 0012: the same keys held many times, and memory for each idle box |

## Decision

On a PC each body has a sluice of its own. The body's launcher starts it, starts it again when it ends, and is the only one that writes its table.

In a cluster nothing changes: the body's boxes use the node's sluice, and the node's side writes its table.

## Consequences

- One body cannot delete the boxes of another or learn its secrets through sluice, and a sluice that ends stops the door of one body only.
- Each further body on a PC costs one more sluice process. What that takes has not been measured.
- An update of Adam reaches the sluice of a body when that body's launcher is started again.

## Signs the decision was wrong

- People run so many bodies on one PC that the memory of their sluices matters.
- sluice gets an owner for each part of its table for another reason.
