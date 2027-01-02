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

/// Whether the request is over 80% of what it may fill.
pub(super) fn due(request: &Request, config: &Config) -> bool {
    let tools = request.tools.iter();
    let tools = tools.map(|t| t.name.len() + t.description.len() + t.schema.len());
    let bytes = request.system.len()
        + tools.sum::<usize>()
        + request.turns.iter().map(turn_bytes).sum::<usize>();
    bytes / BYTES_PER_TOKEN > usable(config) / 5 * 4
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
