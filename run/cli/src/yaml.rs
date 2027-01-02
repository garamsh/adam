//! Exactly one YAML document as the values of JSON, by the core schema of YAML 1.2. Anchors,
//! aliases, tags and a name that is there twice are refused: a spec says each thing once.

use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span};
use serde_json::{Map, Number, Value};

use crate::Failure;

/// How deep lists and mappings may stand in each other.
const DEPTH: usize = 64;

type Events<'a> = Parser<'a, saphyr_parser::StrInput<'a>>;

pub fn one_document(text: &str) -> Result<Value, Failure> {
    let mut events = Parser::new_from_str(text);
    let mut root = None;
    loop {
        match next(&mut events)?.0 {
            Event::StreamEnd => break,
            Event::DocumentStart(_) => {
                if root.is_some() {
                    return Err(Failure::new("the file holds more than one YAML document"));
                }
                let first = next(&mut events)?;
                root = Some(value(&mut events, first, 0)?);
            }
            _ => {}
        }
    }
    root.ok_or_else(|| Failure::new("the file is empty"))
}

fn next<'a>(events: &mut Events<'a>) -> Result<(Event<'a>, Span), Failure> {
    events
        .next_event()
        .unwrap_or_else(|| Ok((Event::StreamEnd, Span::default())))
        .map_err(|wrong: ScanError| Failure::new(format!("yaml: {wrong}")))
}

/// The value that begins with `first`.
fn value<'a>(
    events: &mut Events<'a>,
    first: (Event<'a>, Span),
    depth: usize,
) -> Result<Value, Failure> {
    let (event, span) = first;
    let line = span.start.line();
    let refuse = |what: &str| Err(Failure::new(format!("line {line}: {what}")));
    if depth > DEPTH {
        return refuse("too deep");
    }
    let (anchor, tag) = match &event {
        Event::Scalar(_, _, anchor, tag)
        | Event::SequenceStart(anchor, tag)
        | Event::MappingStart(anchor, tag) => (*anchor, tag.is_some()),
        Event::Alias(_) => return refuse("aliases are not read"),
        _ => return refuse("not a value"),
    };
    if anchor != 0 {
        return refuse("anchors are not read");
    }
    if tag {
        return refuse("tags are not read");
    }
    match event {
        Event::Scalar(text, ScalarStyle::Plain, ..) => plain(&text).or_else(refuse),
        Event::Scalar(text, ..) => Ok(Value::String(text.into_owned())),
        Event::SequenceStart(..) => {
            let mut list = Vec::new();
            loop {
                let item = next(events)?;
                if matches!(item.0, Event::SequenceEnd) {
                    return Ok(Value::Array(list));
                }
                list.push(value(events, item, depth + 1)?);
            }
        }
        _ => {
            let mut object = Map::new();
            loop {
                let key = next(events)?;
                if matches!(key.0, Event::MappingEnd) {
                    return Ok(Value::Object(object));
                }
                let line = key.1.start.line();
                let Value::String(name) = value(events, key, depth + 1)? else {
                    return Err(Failure::new(format!("line {line}: a name has to be text")));
                };
                if object.contains_key(&name) {
                    return Err(Failure::new(format!(
                        "line {line}: {name:?} is there twice"
                    )));
                }
                let item = next(events)?;
                let item = value(events, item, depth + 1)?;
                object.insert(name, item);
            }
        }
    }
}

/// What a value written without quotes is.
fn plain(text: &str) -> Result<Value, &'static str> {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Value::Null),
        "true" | "True" | "TRUE" => return Ok(Value::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Value::Bool(false)),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF"
        | ".nan" | ".NaN" | ".NAN" => {
            return Err("infinity and not-a-number have no place in a spec");
        }
        _ => {}
    }
    let digits =
        |text: &str, radix: u32| !text.is_empty() && text.chars().all(|c| c.is_digit(radix));
    let based = text
        .strip_prefix("0o")
        .map(|rest| (rest, 8))
        .or_else(|| text.strip_prefix("0x").map(|rest| (rest, 16)))
        .filter(|(rest, radix)| digits(rest, *radix));
    if let Some((rest, radix)) = based {
        return u64::from_str_radix(rest, radix)
            .map(Value::from)
            .map_err(|_| "not a number");
    }
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits(unsigned, 10) {
        let number = text.strip_prefix('+').unwrap_or(text);
        return number
            .parse::<u64>()
            .map(Value::from)
            .or_else(|_| number.parse::<i64>().map(Value::from))
            .map_err(|_| "not a number");
    }
    if is_float(unsigned) {
        return text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .ok_or("not a number");
    }
    Ok(Value::String(text.to_owned()))
}

/// `(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`
fn is_float(text: &str) -> bool {
    let all = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => {
            let exponent = exponent.strip_prefix(['-', '+']).unwrap_or(exponent);
            (number, Some(exponent))
        }
        None => (text, None),
    };
    if exponent.is_some_and(|exponent| exponent.is_empty() || !all(exponent)) {
        return false;
    }
    let (whole, part) = number.split_once('.').unwrap_or((number, ""));
    !(whole.is_empty() && part.is_empty()) && all(whole) && all(part)
}
