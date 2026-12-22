# ADR 0007: An engine that acts by itself runs behind a brain plugin, outside every route

> Status: accepted
> Date: 2026-12-22

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

Claude Code and Codex have their own hands: they run commands where they are, not through the core. An agent is wanted on them as they are. A page that captures the computer such an engine runs in can use what the engine can use.

### Options rejected

| Option | Why not |
|---|---|
| Treating the engine's permission question as the wall | the answer is advice to the engine, which holds its own hands |
| An engine in a computer shared with other brains | a captured engine would reach their work |
| An API key or a token in that computer for the model or for a write | a page that captures the computer would have it |
| Running Claude Code on a PC only where MICA is | Adam alone on a PC has to work, and its OS sandbox can hold the engine |
| The yes for a write passing through the body | the body holds the engine's brain plugin, which must not be able to say yes for a person |
| Storing, copying or relaying a person's subscription login | the person makes it themselves where the engine runs, under [MICA's ADR 0119](https://github.com/garamsh/mica/blob/829d084dc7debe4b6e2773e2317cbaca23de4533/docs/architecture/adr/0119-an-organizations-bot-uses-claude-with-an-api-key-by-default-and-a-subscription-only-through-a-sign-in-inside-its-workspace-and-a-desktop-personal-bots-login-is-being-checked-amending-adr-0118-item-11.md) |

## Decision

Such an engine runs inside a computer behind a brain plugin that declares `acts-alone`. Its commands pass no route of the core, so no checker either, and what it did arrives as a report. It gets a computer of the kind [engine inside](../computers.md#two-kinds-of-computer), shared with no other brain. Its permission question becomes an `ask`, and the gateway holds no write token for a place until a person said yes. The yes is given to the host above the body, which tells sluice through sluice's own interface; the body is not on that path. The question shows the place and the right as sluice states them, and the person answers once, at the host. On a PC without MICA, Claude Code runs in Adam's OS sandbox, of the kind engine inside. A subscription login is made by the person themselves where the engine runs, on their own PC or inside the computer.

## Consequences

- Wherever a person signed in, in a MICA computer as on a PC, a captured engine also holds the person's login, which has no limit of ours and can be sent to any host its door allows. On a PC it can change or delete the folder it was given with no checker asked, so it gets a folder made for the agent unless the person chooses their own.
- This is weaker than a brain outside the computer, and the documents say so.
- A page that captures such a computer can spend on its model route up to the limit, which is accepted.
- What the engine did is known from its own report.

## Signs the decision was wrong

- An engine does lasting harm that no missing write token stopped.
- The engines offer a way to give their hands to the core.
- An engine's terms forbid a login made where it runs.
