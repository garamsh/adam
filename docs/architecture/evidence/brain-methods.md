# How public agents work today

Records what public coding agents did on 2026-12-27, for the design of the [LLM brain](../brain.md) and the [comparison](../comparison.md). It is not kept current.

**How to read this.** All sources were opened on 2026-12-27. For agents with public source, the named file was read or searched at the named commit; nothing was run, and a setting or a caller elsewhere may change what the file does. Claude Code's source is not public, so its rows rest on its documentation. No code was copied. What could not be found is under [Not verified](#not-verified).

## What was read

| Agent | Commit | Date of the commit |
|---|---|---|
| Codex | [`2c3aa99b28a441c46d5ccff3deb0e794d7cef93b`](https://github.com/openai/codex/tree/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b) | 2026-12-26 |
| Gemini CLI | [`65067659da4db7a7f354379b7aa118b3cf2b749a`](https://github.com/google-gemini/gemini-cli/tree/65067659da4db7a7f354379b7aa118b3cf2b749a) | 2026-12-23 |
| OpenCode | [`781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c`](https://github.com/anomalyco/opencode/tree/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c) | 2026-12-26 |
| Goose | [`250d77def390b48065d22aa8841e1404361b69d8`](https://github.com/aaif-goose/goose/tree/250d77def390b48065d22aa8841e1404361b69d8) | 2026-12-24 |
| OpenHands SDK | [`4e5990987e4da6fad028d9f85552cbc078bc24bd`](https://github.com/OpenHands/software-agent-sdk/tree/4e5990987e4da6fad028d9f85552cbc078bc24bd) | 2026-12-26 |
| Cline | [`9989d14323e87ca176c90916100e9437751b9129`](https://github.com/cline/cline/tree/9989d14323e87ca176c90916100e9437751b9129) | 2026-12-16 |
| Aider | [`5dc9490bb35f9729ef2c95d00a19ccd30c26339c`](https://github.com/Aider-AI/aider/tree/5dc9490bb35f9729ef2c95d00a19ccd30c26339c) | 2026-05-22 |
| mini-swe-agent | [`eea7bc9f9c5eed05a176203c4eb8734c95d26e1e`](https://github.com/SWE-agent/mini-swe-agent/tree/eea7bc9f9c5eed05a176203c4eb8734c95d26e1e) | 2026-12-18 |
| Claude Code | [documentation](https://code.claude.com/docs/en/how-claude-code-works), no version named on the pages | read 2026-12-27 |

## Long conversations

| Agent | What it does | Source |
|---|---|---|
| Claude Code | summarises when a set window is nearly full; reads its instruction files again from the disk afterwards; gives the paths of up to five changed files; stops with an error when the window fills again at once | [context window](https://code.claude.com/docs/en/context-window), [how it works](https://code.claude.com/docs/en/how-claude-code-works) |
| Codex | summarises at 90% of the window at the latest; keeps up to 20,000 tokens of the user's own messages beside the summary | [limit](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/protocol/src/openai_models.rs), [kept messages](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/core/src/compact.rs) |
| OpenCode | keeps at least 16,000 tokens or 15% of the window free; can write the summary in the background before it is needed; makes the request smaller in steps when it is refused as too long | [compaction](https://github.com/anomalyco/opencode/blob/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c/packages/core/src/session/compaction.ts) |
| Gemini CLI | starts at 50% of the window and keeps the last 30% of the history | [compression](https://github.com/google-gemini/gemini-cli/blob/65067659da4db7a7f354379b7aa118b3cf2b749a/packages/core/src/context/chatCompressionService.ts) |
| Goose | starts at 80% | [threshold](https://github.com/aaif-goose/goose/blob/250d77def390b48065d22aa8841e1404361b69d8/crates/oi-kit-context-management/src/lib.rs) |
| Cline | starts at 90%, aims at 70%, keeps about 20,000 recent tokens; has a way without a model for a request that was refused as too long | [numbers](https://github.com/cline/cline/blob/9989d14323e87ca176c90916100e9437751b9129/sdk/packages/core/src/extensions/context/compaction-shared.ts), [overflow](https://github.com/cline/cline/blob/9989d14323e87ca176c90916100e9437751b9129/sdk/packages/core/src/extensions/context/compaction.ts) |
| OpenHands SDK | counts events (240) and, if set, tokens; keeps the first events; summarises the middle down to half | [condenser](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-sdk/openhands/sdk/context/condenser/llm_summarizing_condenser.py) |
| mini-swe-agent | starts at 90%; keeps the first messages and a summary | [compact](https://github.com/SWE-agent/mini-swe-agent/blob/eea7bc9f9c5eed05a176203c4eb8734c95d26e1e/src/minisweagent/context/compact.py) |
| Aider | summarises the older half of the chat, again if still too long | [history](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/history.py) |

- Anthropic's API can write the summary on request, as a signed block that keeps later turns and their thinking valid. A summary of one's own breaks the check of that thinking. It is a beta: [overview](https://platform.claude.com/docs/en/build-with-claude/compaction), [on request](https://platform.claude.com/docs/en/build-with-claude/compaction-on-demand), [thinking](https://platform.claude.com/docs/en/build-with-claude/compaction-thinking-blocks).
- The same overview says that "response quality degrades as a conversation grows".
- Clearing old tool results breaks the cache each time: [context editing](https://platform.claude.com/docs/en/build-with-claude/context-editing).
- Reading from the cache costs 0.1 times the input price, and 0.05 times on some models: [prices](https://platform.claude.com/docs/en/about-claude/pricing).
- Claude Code gives the model the output of a command that succeeded whole, up to about 30,000 characters. Above that it gives the path of a file and a preview of at most 2,000 characters. Of a command that failed it gives about 10,000 characters, the start and the end: [tools](https://code.claude.com/docs/en/tools-reference#timeout-and-output-limits).

## Commands that take long

Claude Code lets a command run for 2 minutes, or up to 10 when the model asks for it, and can move one to the background or start it there. A `claude -p` run waits for a background command of the main conversation and lets the model take one more turn with its outcome: [limits](https://code.claude.com/docs/en/tools-reference#timeout-and-output-limits), [background work at exit](https://code.claude.com/docs/en/headless#background-tasks-at-exit).

## Changing files

| Agent | What it does | Source |
|---|---|---|
| Claude Code | replaces an exact text that must be there once, or all; asks for a read before, with exceptions for newer models; an edit still goes through on a changed file when the text matches exactly | [Edit tool](https://code.claude.com/docs/en/tools-reference#edit-tool-behavior) |
| Codex | a patch format of its own; looks for the lines exactly, then without spaces at the end, then without spaces at both ends | [search](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/apply-patch/src/seek_sequence.rs) |
| OpenCode | exact replacement; then ignores kinds of quotes and dashes, then spaces at line ends; also has a patch tool | [edit](https://github.com/anomalyco/opencode/blob/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c/packages/core/src/tool/plugin/edit.ts), [patch](https://github.com/anomalyco/opencode/blob/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c/packages/core/src/tool/plugin/patch.ts) |
| Gemini CLI | exact, then flexible, then by a pattern, then by likeness; writes a file by a new file and a rename | [edit](https://github.com/google-gemini/gemini-cli/blob/65067659da4db7a7f354379b7aa118b3cf2b749a/packages/core/src/tools/edit.ts), [write](https://github.com/google-gemini/gemini-cli/blob/65067659da4db7a7f354379b7aa118b3cf2b749a/packages/core/src/services/fileSystemService.ts) |
| OpenHands SDK | exact replacement that must match once | [editor](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-tools/openhands/tools/file_editor/editor.py) |
| Aider | several formats, chosen by model: search and replace blocks, whole files, diffs | [blocks](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/coders/editblock_coder.py), [whole file](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/coders/wholefile_coder.py), [diff](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/coders/udiff_coder.py) |
| mini-swe-agent | no edit tool; the model has `bash` only | [tool](https://github.com/SWE-agent/mini-swe-agent/blob/eea7bc9f9c5eed05a176203c4eb8734c95d26e1e/src/minisweagent/models/utils/actions_toolcall.py) |

Anthropic's text editor tool also asks for one exact match: [text editor](https://platform.claude.com/docs/en/agents-and-tools/tool-use/text-editor-tool).

## When something fails

| Agent | What it does | Source |
|---|---|---|
| Claude Code | up to 10 tries with growing delay; a setting for unattended work goes on longer | [errors](https://code.claude.com/docs/en/errors#automatic-retries), [variables](https://code.claude.com/docs/en/env-vars) |
| Codex | 4 tries of a request and 5 of a stream; a stream may be silent for 5 minutes; does not retry a spending limit | [numbers](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/model-provider-info/src/lib.rs), [retry](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/core/src/responses_retry.rs) |
| Gemini CLI | 10 tries, 5 s to 30 s apart; the same tool call five times counts as a loop | [retry](https://github.com/google-gemini/gemini-cli/blob/65067659da4db7a7f354379b7aa118b3cf2b749a/packages/core/src/utils/retry.ts), [loops](https://github.com/google-gemini/gemini-cli/blob/65067659da4db7a7f354379b7aa118b3cf2b749a/packages/core/src/services/loopDetectionService.ts) |
| OpenHands SDK | 5 tries; four same actions with the same result, or three with the same error, count as stuck | [tries](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-sdk/openhands/sdk/llm/llm.py), [stuck](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-sdk/openhands/sdk/conversation/types.py) |
| Aider | lets the model mend its own error three times | [coder](https://github.com/Aider-AI/aider/blob/5dc9490bb35f9729ef2c95d00a19ccd30c26339c/aider/coders/base_coder.py) |
| mini-swe-agent | stops after three answers in a row that it cannot read, and at a limit of steps, cost or time | [agent](https://github.com/SWE-agent/mini-swe-agent/blob/eea7bc9f9c5eed05a176203c4eb8734c95d26e1e/src/minisweagent/agents/default.py) |

Anthropic's API names `x-should-retry` and `retry-after`; a 429 at a spending limit has no `retry-after` and goes on failing: [errors](https://platform.claude.com/docs/en/api/errors), [limits](https://platform.claude.com/docs/en/api/rate-limits).

## Resuming

| Agent | What it does | Source |
|---|---|---|
| Claude Code | writes each message, tool use and result to a file, and goes on from it under the same session; with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1` it goes on with a turn that was broken off, without a new prompt | [how it works](https://code.claude.com/docs/en/how-claude-code-works#work-with-sessions), [variables](https://code.claude.com/docs/en/env-vars) |
| Codex | writes a session file; a call without a result is given the result "aborted" when the history is built | [file](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/rollout/src/recorder.rs), [missing results](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/core/src/context_manager/normalize.rs) |
| OpenCode | after a restart goes on by itself, up to 10 times for one turn, and tells the model to go on "without repeating completed work"; in one mode a command goes on through a restart and is waited for again, else open calls count as interrupted. Its own comment calls recovery "at-least-once" | [restart](https://github.com/anomalyco/opencode/blob/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c/packages/core/src/session/execution/restart.ts) |
| OpenHands SDK | one file for each event, with a lock; a call without a result gets an error "interrupted before completion" | [events](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-sdk/openhands/sdk/conversation/event_store.py), [open calls](https://github.com/OpenHands/software-agent-sdk/blob/4e5990987e4da6fad028d9f85552cbc078bc24bd/openhands-sdk/openhands/sdk/conversation/impl/local_conversation.py) |

Only OpenCode's file shows a command that is found again after a restart. The [repeat key](../brain.md#resuming-work) of the LLM brain does this for every action.

## Choosing tools, and tool servers

| Agent | What it does | Source |
|---|---|---|
| Claude Code | loads only the names of tool-server tools and lets the model search for the rest | [tool search](https://code.claude.com/docs/en/mcp#scale-with-mcp-tool-search) |
| Codex | holds tool-server tools back when its search tool is on, else gives them all | [exposure](https://github.com/openai/codex/blob/2c3aa99b28a441c46d5ccff3deb0e794d7cef93b/codex-rs/core/src/mcp_tool_exposure.rs) |
| OpenCode | can put tools behind a program that the model writes ("Code Mode"), by model | [tools](https://github.com/anomalyco/opencode/blob/781a52dfe1eb556a08b02a989c8b2ef2ac5abb1c/packages/core/src/tool/AGENTS.md) |

- Anthropic says that the right choice gets harder above 30 to 50 tools, that five common servers take about 55,000 tokens, and that a search saves over 85% of it: [tool search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool).
- The MCP specification of 2026-07-28 removed the session and the handshake, and removed resuming a broken stream: the call is lost and has to be sent as a new one. A server may answer `input_required`. [Changes](https://modelcontextprotocol.io/specification/2026-07-28/changelog).
- Its notes on tools (`readOnlyHint` and others) are "hints", and a client should never decide by them for a server it does not trust: [schema](https://modelcontextprotocol.io/specification/2026-07-28/schema).
- The official Go library supports it from v1.7.0, with four older versions: [Go SDK](https://github.com/modelcontextprotocol/go-sdk/blob/efaaa89e081427590ed1b6bb085666495a83c148/README.md).

## Comparing agents

- Harbor runs Claude Code and one's own agents on the same tasks, each an instruction, an environment and a test script. One's own agent can run outside the environment, and one's own kind of environment can be added: [agents](https://github.com/harbor-framework/harbor/blob/40e942491c849dadf9316b6e8ea66e7735ab33ad/docs-mintlify/agents/custom-agents.mdx), [environments](https://github.com/harbor-framework/harbor/blob/40e942491c849dadf9316b6e8ea66e7735ab33ad/docs-mintlify/sandboxes/custom-sandboxes.mdx), [tasks](https://github.com/harbor-framework/harbor/blob/40e942491c849dadf9316b6e8ea66e7735ab33ad/docs-mintlify/tasks/overview.mdx). Licence Apache-2.0.
- Terminal-Bench 2.0 is a public set of tasks in that form, licence Apache-2.0: [commit `2fd12b88aafdd04a52c298e3940bcb189f9766d6`](https://github.com/harbor-framework/terminal-bench-2/tree/2fd12b88aafdd04a52c298e3940bcb189f9766d6).
- Anthropic measured a difference of 6 points on it from the memory and CPU limits alone, and advises a guaranteed amount and a higher hard limit. Differences below 3 points "deserve skepticism": [infrastructure noise](https://www.anthropic.com/engineering/infrastructure-noise).
- Automatic checks of the end state suit coding tasks, and several runs of each task are needed: [evals for agents](https://www.anthropic.com/engineering/demystifying-evals-for-ai-agents).
- The cost that Claude Code reports is its own estimate and may differ from the bill: [cost tracking](https://code.claude.com/docs/en/agent-sdk/cost-tracking).
- The mode `bypassPermissions` asks for nothing but a few calls, which a `claude -p` run refuses in place of asking. It does not start as root on Linux and macOS: [permission modes](https://code.claude.com/docs/en/permission-modes#skip-all-checks-with-bypasspermissions-mode).
- With an API key set, `claude -p` always uses the key and not a subscription: [variables](https://code.claude.com/docs/en/env-vars).

## How often the rule for moving gives the right answer

We computed it on 2026-12-27 with a small simulation of the [rule](../comparison.md#the-rule), 40,000 comparisons for each row. It assumes:

- 60 tasks in the kinds of the task list, 8 runs for each agent;
- each task's chance of success for Claude Code drawn from a beta distribution with mean 0.75 and weight 2; Adam's chance on the task apart from it by a random part of standard deviation 0.1, set so that the mean difference after cutting at 0 and 1 is the stated one;
- the cost of a run log-normal, with a spread of 0.8 between tasks, 0.35 between runs and, between the agents on one task, 0.2 or 0.4, set so that the expected bill has the stated ratio.

These are guesses. The pilot measures the last one, and the others are held against the first main run. An earlier version of this simulation did not correct the cutting and the mean of the cost, so its "same" Adam was in fact about 1 point worse and 2% dearer.

The share that passes success, kinds and cost together at the first attempt (bound 97.5%). "Two cost rules" is the ratio over all tasks at most 1.10 with cost for each task done at most 1.15; "one cost rule" is cost for each task done at most 1.10:

| Adam in truth | Spread 0.2, two cost rules | Spread 0.2, one | Spread 0.4, two | Spread 0.4, one |
|---|---|---|---|---|
| the same, for the same money | 96% | 93% | 92% | 85% |
| 3 points better | 99.7% | 99% | 98% | 94% |
| 3 points worse | 74% | 68% | 69% | 61% |
| 5 points worse | 45% | 40% | 42% | 36% |
| 10 points worse | 2.5% | 2.0% | 2.3% | 1.9% |
| 1.1 times the cost | 62% | 50% | 69% | 51% |
| 1.2 times the cost | 2.2% | 6.9% | 25% | 16% |
| 60 points worse in one kind of five tasks | 1.6% | 1.5% | 1.6% | 1.4% |

Later attempts, at a spread of 0.2 with the two cost rules:

| Bound | t | The same passes all | 10 points worse passes the success rule |
|---|---|---|---|
| 95% (not used) | 1.671 | 98% | 5.2% |
| 97.5% | 2.001 | 96% | 2.6% |
| 98.75% | 2.300 | 94% | 1.3% |
| 99.375% | 2.576 | 90% | 0.7% |
| 99.6875% | 2.837 | 86% | 0.3% |

- The true shares of the success rule lie a little above the nominal ones, so their sum over all attempts is about 5%, not exactly.
- The bound of the sum holds for tasks that stand for the bots' work and are not fitted to. Mending the brain on the scored tasks would break it.
- If Adam's chance also differs more from task to task (standard deviation 0.2, spread 0.4, two cost rules), the same Adam passes 85% at the first attempt, and one 10 points worse 2.3%.
- The spread is measured on 15 practice tasks, so the choice between the cost rules can go wrong: with 4 runs for each agent a true spread of 0.2 is taken for more than 0.3 in 13% of cases, and one of 0.4 for less in 19%. With 2 runs it would be 28% and 22%.
- Of 60 tasks with 2 runs of Claude Code each, 7.5 fail both and 37.5 pass both on average. More than 10 fail both in 12% of cases, more than 45 pass both in 1.4%.

## Not verified

- What Claude Code does with a command that was running when it was killed. The pages read do not say.
- That OpenAI's models write that patch format better than an exact replacement. It is often said; no measurement was found or made.
- That matching by likeness changes a wrong place in practice, and how often.
- Whether other providers than Anthropic write summaries that keep later turns valid. Codex has a remote way with OpenAI's API; its terms were not read.
- The agents' behaviour when run. Everything here is from reading.
- Whether Harbor can run a MICA computer as its environment. Its page on own environments was read; nothing was tried.
