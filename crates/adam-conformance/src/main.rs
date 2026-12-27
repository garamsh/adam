//! `adam-conformance`: the fakes as a program, for every language. `README.md` says how
//! to call it.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::process::ExitCode;

use adam_conformance::boxes;
use adam_conformance::fake::{self, FakeError, FakePlugin, Faults};
use adam_sdk::start::Key;

const USAGE: &str = "\
usage:
  adam-conformance fake body --dir <folder> [--key <name>=<descriptor>]... [--broken <how>]...
  adam-conformance fake core --dir <folder> [--broken <how>]...
  adam-conformance fake launcher --dir <folder> [--key <name>=<descriptor>]... [--broken <how>]...
  adam-conformance fake plugin <brain|computer|tools> [--broken <how>]...";

#[derive(Default)]
struct Options {
    folder: Option<PathBuf>,
    keys: HashMap<String, Key>,
    broken: Vec<String>,
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["supervise", folder] => boxes::supervise(folder.as_ref()).map_err(FakeError::from),
        ["fake", "plugin", name, rest @ ..] => match (FakePlugin::named(name), options(rest)) {
            (Some(plugin), Ok(options)) => plugin.run_inherited(Faults::new(options.broken)),
            (None, _) => return usage("there is no such plugin"),
            (_, Err(problem)) => return usage(&problem),
        },
        ["fake", part @ ("body" | "core" | "launcher"), rest @ ..] => match options(rest) {
            Ok(options) => run_part(part, options),
            Err(problem) => return usage(&problem),
        },
        _ => return usage("that is no command"),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("adam-conformance {}: {error}", arguments.join(" "));
            ExitCode::FAILURE
        }
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!("adam-conformance: {problem}\n{USAGE}");
    ExitCode::from(2)
}

fn options(words: &[&str]) -> Result<Options, String> {
    let mut options = Options::default();
    for pair in words.chunks(2) {
        let [name, value] = pair else {
            return Err(format!("{} needs a value", pair.concat()));
        };
        match *name {
            "--dir" => options.folder = Some(PathBuf::from(value)),
            "--broken" => options.broken.push((*value).to_owned()),
            "--key" => {
                let (name, number) = value.split_once('=').ok_or("a key is `<name>=<number>`")?;
                let number: RawFd = number.parse().map_err(|_| "a descriptor is a number")?;
                let key = Key::read(number).map_err(|error| format!("the key {name}: {error}"))?;
                options.keys.insert(name.to_owned(), key);
            }
            other => return Err(format!("{other} is not known")),
        }
    }
    Ok(options)
}

fn run_part(part: &str, options: Options) -> Result<(), FakeError> {
    let folder = options
        .folder
        .ok_or_else(|| FakeError::Broken("--dir is needed".to_owned()))?;
    std::fs::create_dir_all(&folder)?;
    let faults = Faults::new(options.broken);
    tokio::runtime::Runtime::new()?.block_on(async {
        match part {
            "core" => fake::core::run(&folder, faults).await,
            "launcher" => fake::launcher::run(&folder, options.keys, faults).await,
            _ => tokio::select! {
                ended = fake::core::run(&folder, faults.clone()) => ended,
                ended = fake::launcher::run(&folder, options.keys, faults.clone()) => ended,
            },
        }
    })
}
