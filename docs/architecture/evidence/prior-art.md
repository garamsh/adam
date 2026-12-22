# Prior art: contracts between an AI, its body and a computer

Records the research of 2026-12-22 on existing contracts and their sources. It is not kept current, and its recommendations came before the design: where they differ, the [responsibility documents](../README.md#index) win. MICA's screen latency, unmeasured here, was [measured later](https://github.com/garamsh/mica/blob/dev/docs/architecture/target.md).

**Scope (owner's decision, 2026-12-22).** Adam is for agents only; training happens elsewhere. Time control, record and replay, and reset are kept only for tests, tracing a problem and recovery. Reward and end signals and batches of bodies are left out.

**How to read this.** "Read" means I opened the source and searched or excerpted it as text. I did not always read it whole, and for some papers I read only the abstract. "Inferred" means my recommendation. I measured nothing: every speed or success number below belongs to its source. Gaps are listed in [Not verified](#not-verified).

## Recommendations

Define our own four small contracts and borrow their shapes. No source I read covers the whole path (observe → decide → act → stop) with fast push, observation-bound actions and replaceable brains. (Inferred.)

### Rules all four share

1. **Protobuf schema, checked in CI with `buf breaking`** (at least `WIRE_JSON`). Never reuse a field number, reserve deleted ones, never add a required field.
2. **Negotiate by version plus a map of named capabilities.** Unknown names are ignored; each side marks what it requires. Later features are new names, not changes.
3. **Stop outranks everything** and never waits in a queue: stop > control > ordered actions > latest-only media > logs.
4. **Two clocks on every message:** monotonic time, and world time tagged with a clock id. World time may jump (restore) or pause (tests), so deadlines and watchdogs never assume it is steady.
5. **Large data goes by reference** (shared memory or a media channel), never inside events.

### 1. Computer contract (Adam ↔ MICA)

- **Base:** exec and files. Display, pointer, keyboard, touch, speaker and microphone are capabilities the user turns on.
- **Observe:** push frames with damage regions; a slow reader gets only the latest. Each observation has an id, a surface id, a generation (bumped on resize, restore or takeover), size, scale or transform, and timestamps. An element tree is optional.
- **Act:** move, button down/up, scroll, key down/up, insert text; touch contacts and clipboard as capabilities. Click and drag are shorthand.
- **Coordinates** are pixels of a named observation. The body converts them; a brain never needs to know the real screen.
- **Every action** carries the observation id it was decided from, an expiry and an idempotency key. It is answered accepted or rejected, then progresses to done, failed, cancelled or **uncertain**. Uncertain is checked by observing, never replayed. The result says what was actually applied.
- **Batches** run in order and stop at the first failure.
- **Ownership:** one holder per device. Human input takes it at once. Losing it or disconnecting releases every held key and button.
- **Optional, for tests and recovery:** pause, snapshot, restore, fork. Restore bumps every generation and drops streams; clients reconnect.

### 2. Plugin contract (inputs, brains, outputs)

- A **manifest** declares kind, capabilities, and the schema of each observation and action feature (name, type, shape, unit, range).
- **Lifecycle:** configure → activate → deactivate → shut down, driven by the body. An inactive plugin gets and sends nothing.
- **Per stream:** keep-last depth, reliable or best-effort, deadline, liveliness, lifespan.
- **Brains** stream output, can be cancelled mid-output, and may return **action chunks** (a timed series that a newer chunk replaces).
- Each message says whether an interruption may drop it.
- One plugin may be both input and output, so see-and-touch tools share observation ids.

### 3. Event contract (the log and the outside)

- Use CloudEvents names (`id`, `source`, `type`, `subject`, `sequence`) on durable and external events. Do not require that envelope on the fast path.
- Every effect leaves: intent (written before dispatch), accepted or rejected, progress, end state, each linked to the observation it used.
- A trace must be enough to debug with: replaying it feeds a brain the same observations in order and compares its proposals, without acting on a computer.
- Recording, for tests and tracing problems, is a side tap, off by default, writing **MCAP**.
- Carry OpenTelemetry trace context. Do not build the schema on the GenAI conventions, which are still moving.

### 4. Driver contract (device ↔ MICA)

- One contract, several implementations (software in the guest first, virtual devices later).
- **Display and input are separate drivers**, unlike the single VNC link used today.
- The **watchdog, neutral state and hard limits live inside the driver**, so they work when the brain, Adam or the network does not.
- A stop is acknowledged by the driver, and it stays stopped until explicitly re-armed.
- The driver reports what it applied, which may be a clipped value.
- Software stop is not a safety-rated emergency stop. A robot needs its own hardware stop.

### Edges, and what stays off the fast path

| Edge | Take | Not for the fast path because |
|---|---|---|
| External LLM agent using our body | Offer an **MCP** server as an adapter | 2026-07-28 is stateless and a broken stream loses the request |
| garam ↔ agents | **A2A** or **ACP** ideas: task states, permission requests, cancel | Task-level messages |
| UI ↔ agent | **AG-UI** event and interrupt shapes | UI-level messages |
| Realtime voice or LLM brain | Provider API inside a brain plugin | Each provider differs |
| Robot middleware | ROS 2, Zenoh or dora as bridge or transport | Using one as the contract ties us to it |

### Before freezing v0.1.0

1. Prove the path with an empty brain: p50 and p99 latency and throughput. The earlier targets (dispatch 5 ms, screen to brain 50 ms, action to input 10 ms, stop 10 ms, under 100 ms added) are design targets, not measurements.
2. Ship a black-box **conformance suite**, versioned with the spec, with a profile per capability and an expected-failures list. Include stale observation, stop mid-batch, disconnect with a key held, and restore.
3. Write one second implementation of something (a fake robot driver is cheapest) to show the contract is not shaped around a desktop.

## Who needs what

| Target | Needs on the contracts | Covered by |
|---|---|---|
| Phone | Multi-touch contacts, rotation and scale changes, element tree, app and system actions, slow screenshots, gestures cancelled by the user | Touch capability, surface generation, named actions, `cancelled` end state |
| Robot arm | Declared joint features with units, action chunks, expiry, watchdog, neutral state, applied value, long actions with feedback | Manifest schema, driver rules, action lifecycle |
| Humanoid | Many devices at once, different rates, reflexes below the brain, ownership per limb, clock sync, priority | Per-device ownership, per-stream QoS, stop priority, clock id |
| Other VM | Same computer contract without MICA; snapshot and fork optional | Capabilities |
| Desktop PC | A real person at the same mouse, consent to attach, unknown window changes, multiple screens | Human-first ownership, several surfaces, generation |
| Control model (not an LLM) | Tensors at fixed rate, chunks, observation history, no text | Feature schema, chunks; text is never required |
| Realtime voice model | Duplex audio, interruption, "how much was actually played", non-blocking tools | Interruptible flag, playback position in the speaker result, async actions |
| Outside training system | Nothing of its own. It attaches through the public contract like any other program | See below |

**Does anything block an outside training system? Nothing found (inferred, not tested).** It can observe, act, record and, where offered, restore. It keeps its own reward and end signals as its own events or outside the protocol, and runs many copies by running many computers. One limit: it runs at the computer's own speed, because v0.1.0 promises no step mode. A later named capability could add one without changing the contract.

## Evidence

### 1. Computer use

| Source | Does well | Stops at |
|---|---|---|
| [Anthropic computer use](https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool), `computer_toolset_20260801` | 17 actions incl. down/up, hold, zoom. Coordinates are pixels of the returned screenshot. Batches stop at first failure | Screenshot loop. No observation ids. Rejects oversized images, so the app scales |
| [OpenAI computer use](https://developers.openai.com/api/docs/guides/tools-computer-use) | Ordered `actions` array, pending safety checks, screen content treated as untrusted | Screenshot loop; also recommends a code harness |
| [OSWorld](https://github.com/xlang-ai/OSWorld), desktop-env 1.0.3 (2026-11-10) | Simple action list or `pyautogui` code; reset from a VM snapshot, useful for repeatable tests | `step` sleeps 2 s then observes; screen size hard-coded |
| [WebDriver BiDi](https://github.com/w3c/webdriver-bidi) editor's draft (repo 2026-12-21) | Input sources, `releaseActions`, events, dialogs, clip and device pixel ratio | Browser only |
| [CDP Input](https://chromedevtools.github.io/devtools-protocol/tot/Input/) (tip of tree) | Mouse, key, touch, text insert, optional timestamp | Browser only, unversioned tip |
| [Android AccessibilityService](https://developer.android.com/reference/android/accessibilityservice/AccessibilityService) | Gestures, node tree, global actions, cancel callback | A new gesture cancels any in progress, the user's included. Screenshots limited to one per 333 ms |
| [Appium XCUITest](https://appium.github.io/appium-xcuitest-driver/latest/reference/execute-methods/) (iOS) | Many named `mobile:` commands | Test harness, not a live control channel (inferred) |
| [RFB](https://github.com/rfbproto/rfbproto/blob/master/rfbproto.rst) | Simple, widely deployed; ContinuousUpdates and Fence extensions add push and flow control | Base protocol is client pull; no observation ids; screen and input share one link |
| [libei](https://gitlab.freedesktop.org/libinput/libei) and [portal RemoteDesktop](https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.RemoteDesktop.xml) | Emulated input kept separate from physical; server can pause it; regions; grouped frames with monotonic time | Linux desktop only; regions need not match real pixels |
| [ext-image-copy-capture](https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml) | Damage regions, presentation time, stopped event | Wayland only |
| [WebRTC data channels, RFC 8831](https://www.rfc-editor.org/rfc/rfc8831.txt) | Ordered or not, reliable or not, priorities | A transport, not a meaning |
| [Skydive](https://openai.com/index/meet-skydive/) (2026-12-14) | Continuous video, acts while watching, person's input always wins, several stops | No public API found. Its 17–26× speed claim is the vendor's |

**Timing matters.** [arXiv 2604.18860](https://arxiv.org/abs/2604.18860) (2026-04-20) reports a mean 6.51 s gap between observing and acting on OSWorld tasks, and that a check just before acting stopped all attacks in two of its classes at under 0.1 s, but not DOM injection. [LiveWorldBench, 2612.08593](https://arxiv.org/abs/2612.08593) (2026-12-05) puts tasks on the world's own clock: 3.7% of trials pass, and frontier models act too late or too rarely in 60%.

- **Take:** pixel coordinates tied to an image, down/up primitives, stop-at-first-failure, `releaseActions`, libei's pause and separation from physical input, damage-based capture.
- **Build on:** RFB or WebRTC as carriers behind the display driver.
- **Avoid:** fixed sleeps after actions, one channel for screen and input, coordinates with no frame reference.

### 2. Robots and control

- **ROS 2** (Lyrical; [QoS](https://github.com/ros2/design/blob/gh-pages/articles/qos.md), [deadline, liveliness, lifespan](https://github.com/ros2/design/blob/gh-pages/articles/qos_deadline_liveliness_lifespan.md), [actions](https://github.com/ros2/design/blob/gh-pages/articles/actions.md), [lifecycle](https://github.com/ros2/design/blob/gh-pages/articles/node_lifecycle.md), [time](https://github.com/ros2/design/blob/gh-pages/articles/130_ros_time.md)). Good: offered-versus-requested QoS, client-made goal ids, accept and feedback and end states, supervised lifecycle, a simulation clock that can jump. Stops: cancel is a request that may be refused, so it is not a stop. These are design articles, which may trail the code.
- **Stop patterns.** [Nav2 collision monitor](https://github.com/ros-navigation/navigation2/tree/main/nav2_collision_monitor) filters velocity after the planner and controller; the most restrictive zone wins. [twist_mux](https://github.com/ros-teleop/twist_mux) arbitrates sources by priority with locks. [MAVLink commands](https://mavlink.io/en/services/command.html) have acknowledgement, progress, a resend counter and cancel.
- **[Zenoh](https://zenoh.io/docs/manual/abstractions/) 1.10.2** (2026-10-28): key expressions, pub/sub/query, hybrid logical clock. A transport candidate.
- **[dora-rs](https://github.com/dora-rs/dora) 1.2.0** (2026-12-04): dataflow with shared memory, Arrow payloads, input timeouts, restart policy, record and replay with node substitution. Claims from its README.
- **[LeRobot](https://github.com/huggingface/lerobot/blob/main/src/lerobot/robots/robot.py) 0.7.1** (2026-12-10): declared observation and action features; `send_action` returns the action actually sent, which may be clipped; `hold()` is unsupported unless the robot implements it. [Real-Time Chunking](https://github.com/huggingface/lerobot/blob/main/docs/source/rtc.mdx) ([arXiv 2506.07339](https://arxiv.org/abs/2506.07339)) infers the next chunk while the current one runs.
- **[Gymnasium](https://github.com/Farama-Foundation/Gymnasium) 1.4.0** (2026-10-05): `step` and `reset(seed, options)`, with `terminated` separate from `truncated`. **[Isaac Lab](https://github.com/isaac-sim/IsaacLab) 3.1.0** (2026-12-19): several simulation steps per action. For an agent, take only seeded reset (repeatable tests) and the difference between a task ending and being cut off, which the action end states already cover.

**Ideas a contract must have for a robot to fit later:** declared features with units, applied-action echo, chunks with replacement, expiry, deadline and liveliness, lifecycle, stop separate from cancel, clock id, ownership.

- **Take:** all of the above as concepts.
- **Build on:** nothing as a hard dependency.
- **Avoid:** cancel used as stop; assuming a robot can "hold" safely; a safety filter that depends on the brain.

### 3. Agents and events

| Source | Take | Where it stops |
|---|---|---|
| [MCP 2026-07-28](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/changelog.mdx) | Per-request version and capabilities, extension map, written [deprecation](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/deprecated.mdx) window of 12 months, trace context | Handshake and sessions removed, no stream resume, [tasks](https://github.com/modelcontextprotocol/ext-tasks) are a polled extension, [cancel](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/basic/patterns/cancellation.mdx) is best effort |
| [ACP](https://github.com/agentclientprotocol/agent-client-protocol) schema 1.39.0 (2026-12-16) | Streaming updates, permission request, cancel with a stop reason, client features behind capabilities | Editor-to-agent turns |
| [A2A](https://github.com/a2aproject/A2A/blob/main/docs/specification.md) 1.0.1 (2026-05-28) | Proto data model with several bindings, input-required and auth-required states | Agent-to-agent tasks |
| [AG-UI](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/events.mdx) (2026-12-20) | Lifecycle, tool call and state delta events; [interrupts](https://github.com/ag-ui-protocol/ag-ui/blob/main/docs/concepts/interrupts.mdx) with id and expiry | UI stream |
| [CloudEvents](https://github.com/cloudevents/spec/blob/main/cloudevents/spec.md) 1.0.2 | Stable names, [sequence](https://github.com/cloudevents/spec/blob/main/cloudevents/extensions/sequence.md), [dataref](https://github.com/cloudevents/spec/blob/main/cloudevents/extensions/dataref.md); intermediaries must forward up to 64 KiB | An envelope only: no priority, ordering guarantee or flow control |
| [AsyncAPI](https://github.com/asyncapi/spec/blob/master/spec/asyncapi.md) 3.1.0 | Could document external channels (skimmed only) | Describes, does not run |
| [OpenAI Realtime](https://developers.openai.com/api/docs/guides/realtime-conversations) | WebRTC or WebSocket, voice activity detection, truncate history to the audio actually played | 60-minute sessions |
| [Gemini Live](https://ai.google.dev/gemini-api/docs/live-api/capabilities) | [Non-blocking tools](https://ai.google.dev/gemini-api/docs/live-api/tools) with scheduling, tool cancellation on interruption | Support varies by model; video input at 1 FPS on the model I checked |
| [Pipecat](https://github.com/pipecat-ai/pipecat/blob/main/src/pipecat/frames/frames.py) 1.19.0 (2026-12-18) | Priority system frames, ordered data and control frames, per-frame interruptible flag | A framework, not a wire contract |
| [LiveKit Agents](https://docs.livekit.io/agents/logic/turns/) 1.9.6 (2026-12-18) | Turn detection, tells backchannel from interruption, resumes after a false one | Same |

- **Take:** capability maps, deprecation window, permission request and interrupt shapes, frame priority classes, truncation to what was played.
- **Build on:** MCP, A2A or ACP at the edges only.
- **Avoid:** polling, best-effort cancel as stop, base64 media in JSON on our inner path.

### 4. Schema and compatibility

| Source | How it evolves | Take or avoid |
|---|---|---|
| [Protobuf](https://protobuf.dev/best-practices/dos-donts/) 37.1, editions; [buf breaking](https://buf.build/docs/breaking/rules/) | Field numbers; rule categories from source to wire | **Take.** Widest tooling |
| [FlatBuffers](https://flatbuffers.dev/evolution/) 26.12.11 | Append only, deprecate, never remove; zero copy | Only if measurement shows decoding matters |
| [Cap'n Proto](https://capnproto.org/language.html) | Numbered fields; RPC with [promise pipelining](https://capnproto.org/rpc.html) | Skip: less tooling (inferred) |
| [WIT](https://github.com/WebAssembly/component-model/blob/main/design/mvp/WIT.md), [WASI](https://github.com/WebAssembly/WASI) 0.3.3 | Semver packages, since/unstable/deprecated gates, async streams | Borrow the gates; revisit for sandboxed plugins |
| [LSP 3.18](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/) | Capabilities at start, ignore unknowns, position encoding negotiated with a mandatory fallback | **Take**, and apply it to coordinate and audio formats |
| [Wayland](https://wayland.freedesktop.org/docs/html/ch04.html) | Per-interface version, bind the minimum | **Take** per-capability versions |
| [Kubernetes deprecation](https://kubernetes.io/docs/reference/using-api/deprecation-policy/) | GA not removed within a major; versions round-trip | **Take** a written policy |

**Conformance:** [Kubernetes](https://github.com/kubernetes/community/blob/master/contributors/devel/sig-architecture/conformance-tests.md) uses the non-optional, non-flaky end-to-end tests of GA features. [OCI distribution](https://github.com/opencontainers/distribution-spec/blob/main/conformance/README.md) is a black-box suite with optional categories and a results report. [wlcs](https://github.com/canonical/wlcs) hooks into the compositor through a module. [MCP conformance](https://github.com/modelcontextprotocol/conformance) has scenarios per spec version, a baseline of expected failures and wire-schema checks. **Take** the OCI and MCP shape; **avoid** wlcs-style in-process hooks, which bind tests to one implementation.

### 5. Record and replay

| Format | Good | Stops at | Verdict |
|---|---|---|---|
| [MCAP](https://mcap.dev/spec) (python lib 1.7.0, 2026-12-02) | Any encoding incl. Protobuf, schemas inside the file, log and publish time, chunk index, unknown fields ignored | A container: meaning is ours | **Write this** |
| [rosbag2](https://github.com/ros2/rosbag2) | MCAP storage, simulation time, splitting, snapshot mode | ROS tooling | Take the features |
| [LeRobotDataset v3](https://github.com/huggingface/lerobot/blob/main/docs/source/lerobot-dataset-v3.mdx) | Parquet plus MP4 shards, features and fps | Fixed-rate training data, not an event log | Not ours; an outside system can convert from MCAP |
| [OpenTelemetry](https://github.com/open-telemetry/semantic-conventions-genai) (semconv 1.46.0) | Common tracing | GenAI and MCP conventions moved out and are in development | Trace context only |

Screens and microphones capture secrets, so recording stays opt-in with its own retention rule. Deterministic replay of a real computer is not promised by any of these; replay means replaying the event log to a brain, not redoing effects. (Inferred.)

### 6. Action checks and stop

| Design | Idea | Limit |
|---|---|---|
| [NOCA, 2612.29645](https://arxiv.org/html/2612.29645) (2026-12-17) | A proposal is not authority. Controllers issue observation ids with generation and epoch; preflight checks focus and geometry; a batch stops at the first failed or uncertain action; intent is logged first; uncertain effects are reconciled; approval bound to exact action and arguments | In-app content changes that keep focus and geometry pass; idempotency records are lost on restart; browser and terminal binding is weaker |
| [Approval integrity, 2610.21063](https://arxiv.org/abs/2610.21063) (2026-10-15) | Approval must be unforgeable by the agent and name exactly what it approves; execute only the stored call | Reports 4 of 8 runtimes letting arguments change after approval |
| [Claude Code auto mode](https://www.anthropic.com/engineering/claude-code-auto-mode) | Injection probe on inputs, two-stage classifier on actions | 17% false negatives on real overeager actions, so a classifier is a layer, not a boundary |
| [Managed Agents policies](https://platform.claude.com/docs/en/managed-agents/permission-policies) | `always_allow`, `always_ask`, `auto` | Tool level, not screen level |
| [CaMeL, 2503.18813](https://arxiv.org/abs/2503.18813) and [design patterns, 2506.08837](https://arxiv.org/abs/2506.08837) | Separate control from untrusted data | Costs some task success (77% vs 84% on AgentDojo); abstracts only |
| Skydive (above) | Checks run live and can block; asks and pauses before sending or deleting | Vendor description |

- **Take:** observation binding, preflight, expiry, intent-first log, `uncertain`, exact-call approval shown from the stored action.
- **Build on:** an action check as its own plugin stage between brain and output. File deletion and arm motion never cross the network gateway, so sluice alone cannot cover them.
- **Avoid:** putting the reflex or stop path through the brain or the checker; treating screen text as instructions; retrying uncertain effects.

### 7. Sandboxes as computers

| System | Computer interface | Snapshot and fork | Lesson |
|---|---|---|---|
| [E2B](https://e2b.dev/docs/sandbox/persistence) 2.68.0 (2026-12-14) | Commands, files; [desktop](https://github.com/e2b-dev/desktop) over VNC, one stream | Pause keeps disk and memory; [snapshot](https://e2b.dev/docs/sandbox/snapshots) spawns many | Snapshot drops all live connections |
| [Daytona](https://www.daytona.io/docs/en/computer-use/) 0.190.0 (2026-06-23) | Mouse, keyboard, screenshot, recording over Xvfb and VNC | Fork on VM sandboxes only; warm pools | Say which capabilities an implementation lacks |
| [Modal](https://modal.com/docs/guide/sandbox-snapshots) | Code execution | Filesystem, directory and memory snapshots with expiry (memory 7 days) | Snapshots expire; expose that |
| [agent-sandbox](https://github.com/kubernetes-sigs/agent-sandbox) 1.0.15 (2026-12-17) | None seen | Pause and resume keeping the volume; warm pool; pod snapshot on the roadmap; no fork seen | Possible cluster host for MICA, not a computer contract |
| [OpenShell](https://docs.nvidia.com/openshell/latest/about/architecture.html) 0.1.13 (2026-12-16) | Policy and egress; no GUI seen | Not examined | Supervisor outside the boundary, placeholders for credentials, fails closed |
| [Managed Agents](https://www.anthropic.com/engineering/managed-agents) (2026-04-08; API beta 2026-04-01) | `execute(name, input) → string`; bash and files; no computer use there | Not examined | Split log, harness and sandbox; credentials unreachable from the sandbox |

- **Take:** durable log separate from the running agent and from the computer; snapshot and fork as optional capabilities; fail closed.
- **Build on:** these as models for MICA's lifecycle calls.
- **Avoid:** a string-only `execute` as the computer contract: it cannot carry frames, streams or stop.

## Not verified

- **No measurement** of any kind. Current screen latency in MICA is still unmeasured.
- **RDP:** pages fetched, frame acknowledgement details not extracted, so no claim about RDP.
- **Matter** certification: only a stub page. **ISO 13850** (emergency stop): paywalled, not read; the hardware-stop line is general knowledge.
- **ROS 2** current documentation blocked automated reading; **MoveIt Servo** stale-command timeout seen only in a search result.
- **iOS** beyond the command list; **AsyncAPI** skimmed.
- **Vendor or README claims** not reproduced: Skydive, dora-rs, Managed Agents latency.
- Other TOCTOU papers (arXiv 2603.00476, 2603.14707) seen only as search snippets and not relied on.
- Whether Cloud Hypervisor's generic vhost-user device can carry display and input for the driver contract is untried.
