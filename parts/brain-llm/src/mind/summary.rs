//! A long conversation: when its older part becomes a summary, and what is asked for one.

use super::Config;
use super::state::State;
use crate::provider::{Block, Request, Turn};

/// The tokens of the newest turns that stay word for word.
const KEPT_TOKENS: usize = 20_000;
/// Bytes of a request for one token, about.
const BYTES_PER_TOKEN: usize = 4;

const ASK: &str = "Summarise the conversation that follows for the one who goes on with it. Say the goal, what was decided and why, what was tried and failed, what is left, and the next step. Write only the summary.";

/// The tokens that a request may fill: the window less the room for the answer.
fn usable(config: &Config) -> usize {
    config.window.saturating_sub(config.max_tokens) as usize
}

fn turn_bytes(turn: &Turn) -> usize {
    match turn {
        Turn::Brain(blocks) => blocks
            .iter()
            .map(|block| match block {
                Block::Text(text) => text.len(),
                Block::Result { call, text, .. } => call.len() + text.len(),
            })
            .sum(),
        // The turn as it came holds its words and calls, and may hold more.
        Turn::Model { raw, text, calls } => {
            let calls = calls.iter().map(|call| call.name.len() + call.input.len());
            let made = text.len() + calls.sum::<usize>();
            made.max(raw.as_ref().map_or(0, String::len))
        }
    }
}

/// What stands where a result was left out.
const LEFT_OUT: &str = "[left out to make room]";
/// The bytes that stay of a long text.
const CLIPPED: usize = 8_000;

/// A text is clipped only where that makes it shorter.
fn long(text: &str) -> bool {
    text.len() > CLIPPED + 100
}

fn clip(text: &mut String) -> usize {
    if !long(text) {
        return 0;
    }
    let before = text.len();
    let head = text.floor_char_boundary(CLIPPED / 2);
    let tail = text.ceil_char_boundary(before - CLIPPED / 2);
    let gap = format!("\n[{} bytes left out to make room]\n", tail - head);
    text.replace_range(head..tail, &gap);
    before - text.len()
}

fn leave_out(text: &mut String) -> usize {
    let freed = text.len().saturating_sub(LEFT_OUT.len());
    if freed > 0 {
        LEFT_OUT.clone_into(text);
    }
    freed
}

impl State {
    /// Whether [`State::shrink`] can free anything.
    pub(super) fn shrinkable(&self) -> bool {
        let droppable = |text: &str| text.len() > LEFT_OUT.len();
        let told = |block: &Block| match block {
            Block::Text(text) => long(text),
            Block::Result { text, .. } => droppable(text),
        };
        self.turns.iter().any(|turn| match turn {
            Turn::Brain(blocks) => blocks.iter().any(told),
            Turn::Model { .. } => false,
        }) || self.inbox.iter().any(told)
            || self.summary.as_deref().is_some_and(long)
            || self.calls.iter().any(|open| {
                open.result
                    .as_ref()
                    .is_some_and(|(text, _)| droppable(text))
            })
    }

    /// Frees `free` bytes, about: the results of tools go first, the oldest first, and then the
    /// middle of long texts.
    pub(super) fn shrink(&mut self, mut free: usize) {
        self.forget_raw();
        for turn in &mut self.turns {
            let Turn::Brain(blocks) = turn else { continue };
            for block in blocks {
                if let Block::Result { text, .. } = block
                    && free > 0
                {
                    free = free.saturating_sub(leave_out(text));
                }
            }
        }
        for open in &mut self.calls {
            if let Some((text, _)) = &mut open.result
                && free > 0
            {
                free = free.saturating_sub(leave_out(text));
            }
        }
        let turns = self.turns.iter_mut().flat_map(|turn| match turn {
            Turn::Brain(blocks) => blocks.as_mut_slice(),
            Turn::Model { .. } => &mut [],
        });
        for block in turns.chain(&mut self.inbox) {
            if let Block::Text(text) = block
                && free > 0
            {
                free = free.saturating_sub(clip(text));
            }
        }
        if free > 0
            && let Some(summary) = &mut self.summary
        {
            clip(summary);
        }
        // What a later summary keeps word for word has to fit too.
        for words in &mut self.words {
            clip(words);
        }
    }
}

/// The bytes that are to be freed so that the request fits.
pub(super) fn excess(request: &Request, config: &Config) -> usize {
    let bytes = size(request);
    let over = bytes.saturating_sub(usable(config) / 5 * 4 * BYTES_PER_TOKEN);
    // The model's API may count more than this guess does.
    if over > 0 { over } else { bytes / 4 }
}

/// Whether the request is over 80% of what it may fill.
pub(super) fn due(request: &Request, config: &Config) -> bool {
    size(request) / BYTES_PER_TOKEN > usable(config) / 5 * 4
}

fn size(request: &Request) -> usize {
    let tools = request.tools.iter();
    let tools = tools.map(|t| t.name.len() + t.description.len() + t.schema.len());
    request.system.len()
        + tools.sum::<usize>()
        + request.turns.iter().map(turn_bytes).sum::<usize>()
}

/// The number of the older turns that a summary can stand for, if there is any.
pub(super) fn cut(state: &State, config: &Config) -> Option<usize> {
    let room = KEPT_TOKENS.min(usable(config) / 4) * BYTES_PER_TOKEN;
    let turns = &state.turns;
    let mut bytes = 0;
    let mut from = turns.len();
    while from > 0 && bytes + turn_bytes(&turns[from - 1]) <= room {
        from -= 1;
        bytes += turn_bytes(&turns[from]);
    }
    // The kept part begins with a turn of the model, so that no result loses its call.
    let model = |turn: &Turn| matches!(turn, Turn::Model { .. });
    let mut keep = (from..turns.len())
        .find(|&at| model(&turns[at]))
        .unwrap_or(turns.len());
    if !state.calls.is_empty() {
        keep = keep.min(turns.iter().rposition(model)?);
    }
    (keep > 0).then_some(keep)
}

/// The request for the summary of the first `keep` turns.
pub(super) fn request(state: &State, config: &Config, keep: usize) -> Request {
    let mut text = state.summary.clone().unwrap_or_default();
    for turn in &state.turns[..keep] {
        match turn {
            Turn::Brain(blocks) => {
                for block in blocks {
                    match block {
                        Block::Text(words) => text.push_str(&format!("\nTold: {words}")),
                        Block::Result { text: came, .. } => {
                            text.push_str(&format!("\nResult: {came}"));
                        }
                    }
                }
            }
            Turn::Model {
                text: said, calls, ..
            } => {
                text.push_str(&format!("\nYou: {said}"));
                for call in calls {
                    text.push_str(&format!("\nCall: {} {}", call.name, call.input));
                }
            }
        }
    }
    // The summary's own request has to fit: the oldest is left out.
    let most = usable(config) / 5 * 4 * BYTES_PER_TOKEN;
    let from = text.ceil_char_boundary(text.len().saturating_sub(most));
    Request {
        model: config.model.clone(),
        system: ASK.to_owned(),
        tools: Vec::new(),
        turns: vec![Turn::Brain(vec![Block::Text(text.split_off(from))])],
        max_tokens: config.max_tokens,
        window: config.window,
    }
}
