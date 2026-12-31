# Voice brain

Governs how the brain plugin for APIs of models that hear and speak works: what it hears, how it speaks, when it falls silent, what it keeps and what it does when something fails.

This is the accepted design of Adam. It is built in `internal/voice/` and `cmd/adam-brain-voice`, for one API: OpenAI's Realtime API over a WebSocket. It has run against a fake of that API and, by hand, against the real one, for the [trial](order.md#the-trial-before-the-contracts-settle). It has not been tried with a person's own microphone and speaker.

What every brain is held to is under [plugins](plugins.md#brains), and what the contracts give a brain that speaks under [an output that flows](core.md#an-output-that-flows).

## Current decisions

### Hearing and speaking

- It takes the first `microphone` and the first `speaker` it is given that have one channel at 24,000 samples a second, the format of the API. It changes no sound into another format: with devices of other formats alone it says that it is stuck, and names the device.
- All that the microphone hears goes to the model, silence too. The API finds where speech begins and ends, and answers by itself when it ends.
- What is heard while a conversation is being opened is kept, up to the last 5 s. What is heard before the brain runs is lost.
- Each part of an answer is one `play`. The API sends an answer faster than it is played, so the brain holds what goes beyond the speaker's limit and sends it as the speaker goes on.
- What a person writes goes to the model with the name of who wrote it, and is answered aloud. It is done with when its answer was played.
- It asks for no other kind, so it has no tools and answers with nothing but sound.

### When it falls silent

- **New speech cuts off all that plays.** The brain cancels each `play` as soon as the API says that speech began, and the API stops its answer by itself. What still comes of that answer is dropped.
- **The model is told how much of the answer was heard**, from the position with which the `play` ended, so that the conversation holds nothing that nobody heard. A part whose first sound comes after the cut-off counts as not heard. The next answer is asked for after that.
- A text cuts an answer off as speech does.
- After a `halt`, and while the [disk is full](failure.md), it neither hears nor speaks. What was heard and not yet answered is forgotten.
- What a brain had playing when it died is ended by the core. When it finds one that went on, it cancels it.

### What it keeps

- Its [state](core.md#inputs-and-the-brains-state) says which inputs and ends it is done with and what the last answer used. Use is [reported](boxes.md#the-key-of-a-model-api) after it is written down, each time under the same name, so that none is counted twice.
- **A conversation is not kept.** After a restart of the brain, a broken connection or the API's own limit on the length of a session, the next conversation begins with the instructions alone. A text that was not answered to its end is asked again in it, and speech is not.
- An answer that the model had finished is played to its end although its conversation is gone.

### When something fails

| What | Then |
|---|---|
| The connection breaks, or the API says nothing for a minute while it owes an answer | another conversation, after a wait that grows from half a second to a minute |
| The API refuses the key or the setup, or the box may not reach its address | the brain says that it is stuck and needs a person, lets go of the texts that wait, and tries again each minute |
| An answer fails | it is asked for again, three times in all. Then the brain says that it is stuck, and answers what comes next |
| A `play` fails | the answer ends, and the model is told how much was heard |

- What the API says in words about an error is not passed on, since it may name the key. Its codes are.
- A limit of the spec on steps, cost or time is refused at the start: a conversation has no task that could reach it.
- The key, the box's door and `base_url` are as for the [LLM brain](brain.md#the-loop-and-the-log).

### How it is tried

`tests/voice` runs the built brain, the core and the fake sound devices of the [trial](order.md#the-trial-before-the-contracts-settle) against a fake of the API, with a fake launcher in place of the boxes. The fake API is in `internal/voice/openai/openaitest`. Its messages come from the API's public documents, and `session.json` there names the page of each.

The same suite holds a run against the real API, which is made only when it is given a file with a key. The key, the brain, the core and the fake sound devices are as above. A relay between the brain and the API takes down each message, ends a run at its limits of time, length and number of answers, and counts what each run cost into a ledger. A run does not begin when it could take the ledger above 1.5 US dollars. What a person says is made by espeak-ng. CI runs the same run against the fake API.

What the runs of 2027-01-01 showed, one with `gpt-realtime-2.1-mini` and four with `gpt-realtime-2.1`:

- The speaker's file held the beginning of the first answer, then the second one whole. The position that the brain told the API was the length of the first part.
- No event of the API was an error, and the brain needed no change. The API sends fields that the fake did not have, which the brain does not read.
- The speaker was silent about 0.3 s after a person began to speak into an answer. Until the API said that speech began, about the same time had passed: what the brain, the core and the speaker add was 6 ms at most, where the fake speaker writes every 5 ms.
- The first sound of an answer came 1.3 to 2.3 s after a person stopped speaking, 0.5 s of which the API waits for silence.

## Rationale

- [ADR 0015](adr/0015-a-brain-that-calls-a-model-api-holds-its-key.md): why the brain holds the key.
- [ADR 0016](adr/0016-the-contracts-settle-only-after-an-llm-a-realtime-voice-api-and-a-simulated-arm-attach.md): why a voice brain is tried before the contracts settle.
- [ADR 0021](adr/0021-an-output-that-flows-is-one-action-that-takes-pieces.md): why a cut-off ends with a position.
- A program of its own, beside the LLM brain: that one works in steps from a log that holds the whole conversation, and an API that hears holds the conversation itself.
- The API decides when a person speaks. A second judge in the brain would cut answers off at other places than those the model knows of.

## Open questions

| Question | Answered by |
|---|---|
| Whether what was said before a new conversation has to be given to the model again. A session of this API ends after 60 minutes, and the runs of the [trial](order.md#the-trial-before-the-contracts-settle) are shorter | use with a person's own microphone and speaker, in [step 12](order.md#what-stays-in-step-12) |
| How long a cut-off takes on real devices, and what the echo of the speaker in the microphone does to it | [step 12](order.md#what-stays-in-step-12) |
