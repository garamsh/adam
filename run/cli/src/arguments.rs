//! Flags as the command line has always read them: they may stand before, between or after the other
//! arguments, begin with one dash or two, and everything after `--` is one of the others.

use std::io::Write;
use std::num::IntErrorKind;

use crate::Failure;

/// A flag of a command.
#[derive(Clone, Copy)]
pub struct Flag<'a> {
    pub name: &'static str,
    /// What its value is called, and nothing for one that takes none.
    pub value: Option<&'static str>,
    pub help: &'a str,
}

pub const BRAIN: Flag = Flag {
    name: "brain",
    value: Some("string"),
    help: "the brain, where the body has several",
};

pub const REASON: Flag = Flag {
    name: "reason",
    value: Some("string"),
    help: "one plain sentence",
};

/// What was given to a command.
pub struct Arguments {
    flags: Vec<(&'static str, String)>,
    pub rest: Vec<String>,
}

impl Arguments {
    /// The value of a flag, empty when it was not given.
    pub fn value(&self, name: &str) -> &str {
        self.all(name).last().copied().unwrap_or("")
    }

    pub fn given(&self, name: &str) -> bool {
        !self.all(name).is_empty()
    }

    /// Each value of a flag, in the order given.
    pub fn all(&self, name: &str) -> Vec<&str> {
        let of_it = self.flags.iter().filter(|(flag, _)| *flag == name);
        of_it.map(|(_, value)| value.as_str()).collect()
    }
}

pub fn parse(
    command: &str,
    flags: &[Flag<'_>],
    arguments: &[String],
    err: &mut dyn Write,
) -> Result<Arguments, Failure> {
    let mut parsed = Arguments {
        flags: Vec::new(),
        rest: Vec::new(),
    };
    let mut left = arguments.iter();
    while let Some(argument) = left.next() {
        if argument == "--" {
            parsed.rest.extend(left.cloned());
            break;
        }
        let Some(flag) = argument.strip_prefix('-').filter(|flag| !flag.is_empty()) else {
            parsed.rest.push(argument.clone());
            continue;
        };
        let flag = flag.strip_prefix('-').unwrap_or(flag);
        let (name, value) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (flag, None),
        };
        let wrong = match flags.iter().find(|known| known.name == name) {
            None if name == "h" || name == "help" => "flag: help requested".to_owned(),
            None => format!("flag provided but not defined: -{name}"),
            Some(known) => {
                let value = match (known.value, value) {
                    (None, value) => Some(value.unwrap_or_else(|| "true".to_owned())),
                    (Some(_), Some(value)) => Some(value),
                    (Some(_), None) => left.next().cloned(),
                };
                match value {
                    Some(value) => match read(known, &value) {
                        Ok(value) => {
                            parsed.flags.push((known.name, value));
                            continue;
                        }
                        Err(wrong) => wrong,
                    },
                    None => format!("flag needs an argument: -{name}"),
                }
            }
        };
        if wrong != "flag: help requested" {
            writeln!(err, "{wrong}")?;
        }
        writeln!(err, "Usage of {command}:")?;
        for flag in flags {
            let value = flag
                .value
                .map(|value| format!(" {value}"))
                .unwrap_or_default();
            writeln!(err, "  -{}{value}\n    \t{}", flag.name, flag.help)?;
        }
        return Err(Failure::new(wrong));
    }
    Ok(parsed)
}

/// The value in one form, when it is one the flag takes.
fn read(flag: &Flag<'_>, value: &str) -> Result<String, String> {
    let name = flag.name;
    match flag.value {
        None => match value {
            "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok("true".to_owned()),
            "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok("false".to_owned()),
            _ => Err(format!(
                "invalid boolean value {value:?} for -{name}: parse error"
            )),
        },
        Some("uint") => value
            .parse::<u64>()
            .map(|number| number.to_string())
            .map_err(|wrong| {
                let what = match wrong.kind() {
                    IntErrorKind::PosOverflow => "value out of range",
                    _ => "parse error",
                };
                format!("invalid value {value:?} for flag -{name}: {what}")
            }),
        Some("seconds") => value
            .parse::<i64>()
            .map(|number| number.to_string())
            .map_err(|_| format!("invalid value {value:?} for flag -{name}: parse error")),
        Some(_) => Ok(value.to_owned()),
    }
}
