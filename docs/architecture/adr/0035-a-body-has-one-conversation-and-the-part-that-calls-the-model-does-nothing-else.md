# ADR 0035: A body has one conversation, and the part that calls the model does nothing else

> Status: accepted
> Date: 2027-01-02

Append-only: once merged, the body below is not rewritten. A fact later found wrong is corrected in an appended note, not edited out; a revised decision is a new ADR that supersedes this one.

## Context

The text brain is one process that does two things. It calls the model with the key, and it keeps the conversation: what goes into a request, what is summed up, which tools there are, what is asked again. The two change for different reasons, one with each provider and one with how long work is carried on, and they need different things: the first a key and a way out of its box, the second the devices. Hosts also have many conversations, some at the same time.

### Options rejected

| Option | Why not |
|---|---|
| Several conversations in one body, each with a name | every word of memory, the tools, the rights of an action, cancelling and forgetting would each need the name, and one process would still see them all. A body of its own keeps them apart with what is there already |
| Several text brains in one body, one for each conversation or helper | it is no longer clear who acts: identity, rights, a halt and the record of use belong to a body |
| The key and the conversation in one process, as now | each provider is built into the program that keeps the conversation, and a key belongs in the smallest process that can use it |
| The model behind a contract of its own | an action with pieces carries it, with its stop, its loss and its limits |
| The part that calls the model keeps the conversation, and gets only what is new | it would have to remember, and the two could disagree on what was said |

## Decision

1. **A body is one subject that works, and has one conversation.** Parts that serve that subject, such as a fast and a deep model, may be in one body. No contract names a conversation: it is what the folder of the body holds.
   - A helper that a bot gives work to is a body of its own, in processes of its own, where the bot is: on the same PC or in the same Pod. So is each further conversation of the same bot.
   - A program outside every AI starts and ends these bodies, within limits and rights that were set before. It reads nothing of their work, and no AI reaches it. Without a host above it a file of settings sets the limits.
2. **The brain is two parts.** The **brain** only calls the model. The **context part** keeps the conversation, uses the devices, decides what a request holds, and asks again after a failure. Both are parts of the [Link contract](0032-one-contract-of-words-goes-over-every-way-and-replaces-the-plugin-contract.md), and the core knows neither.
3. **The brain gives devices of the new common kind `adam.garam.sh/model/v1alpha1`**, one for each model, with one action, `answer`. Every request holds the whole conversation and the answer comes back in pieces. The brain asks its provider once for each action and keeps nothing between two.
4. **The context part knows no provider.** It reads the window and the limits of a model from the values of its device. It keeps the provider's own form of an answer unread and gives it back unchanged, and leaves it out once anything before it in the conversation changed.
5. **Each text in a request says whether the model may follow it as an instruction.** The context part writes that from what the core told it, and the brain puts the text where its provider wants such a text.
6. **The answer of a model is trusted no more than what the model was given.** A part that is asked to act by a part which read something untrusted counts as one that read it. An end of an action that does not say it is trusted is not, and the core says it only by the spec.
7. **This changes [ADR 0015](0015-a-brain-that-calls-a-model-api-holds-its-key.md) in four points.** The rest of it stands.
   - The process that holds the key is the brain of point 2. It uses no device and has no saved state, and a spec that gives a part with a key either of them is refused.
   - Its condition, that nothing the model can ask for reads the process or its files, is that of the process with the key. The context part is not bound by it.
   - The brain counts what each call used. The context part adds it up, stops at the limit that the spec sets, and reports it to the host.
   - The door to the model's provider is in the brain's box alone. The box of the context part has no door, no host and no key.
8. **The context part takes over the name of the brain before it**, since the core keeps a conversation by the name of its part. So a conversation goes on over the change. The brain that only calls the model gets a new name, and a spec is changed by hand once.

## Consequences

- A conversation outlives the death of the brain, and so does a command that runs. The question to the model is asked again and paid again, as today.
- Another provider is another part with the same suite, and nothing of the conversation is touched.
- The whole conversation goes over the core with each question.
- The brain has limits of its own on the length of a request and on how many run at once, beside those of the context part.
- A host that runs several conversations at once pays for a core and its parts for each.

## Signs the decision was wrong

- The request of one body differs in its bytes before and after the split, so that the provider's cache is lost.
- A provider needs something in the context part that only it has.
- The memory of a body for each conversation, and not the computer or the model, is what limits how many run at once.
