# ADR 0038: The core says what a part uses and is not there, and the brain waits for it once

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

The parts of a body start side by side, so the text brain can be told of a task before a part that it uses has registered. It could not know that one was still to come. Its tools were fixed for the whole task, so that the start of each request stayed the same bytes for the provider's cache: a computer or a tool server that came a moment late was missing from all of the task.

### Options rejected

| Option | Why not |
|---|---|
| The brain's settings name the parts to wait for | the spec says it already, and the two can differ |
| The core holds `Ready` back until every part has registered | how long to wait is then the core's, and a part that never comes needs a limit there |
| Wait a fixed time at each start | a body whose parts are all there pays it too |
| Keep the tools fixed for the task | the model cannot act for all of it |

## Decision

1. **`Ready.unregistered` names what the part uses and has no unit attached.** The core states that and decides nothing.
2. **The text brain waits for those once after its start**, ends the wait as soon as all are there, and after a limit goes on and names the missing ones to the model.
3. **What comes for the first time changes the tools of the next request**, also during a task. What goes away, and what a server that is there adds to its list, does not.

## Consequences

- A body with a part that never comes pays the limit once after each start of the brain.
- Where no part of the spec says `uses`, every other part is waited for, also one that gives the brain nothing.
- The provider's cache is lost once for each late part.
- A core that says nothing of it is not waited for.
