//! `adam-conformance`: the fakes and the suites as a program, for every language. `README.md`
//! says how to call it.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::process::ExitCode;

use adam_conformance::boxes;
use adam_conformance::children::Secret;
use adam_conformance::fake::{self, FakeError, FakePlugin, Faults};
use adam_conformance::stop::{self, Parent};
use adam_conformance::suite::{self, Subject};

const USAGE: &str = "\
usage:
  adam-conformance fake body --dir <folder> [--parent-fd <descriptor>]
      [--key <name>=<descriptor>]... [--broken <how>]...
  adam-conformance fake core --dir <folder> [--parent-fd <descriptor>] [--broken <how>]...
  adam-conformance fake launcher --dir <folder> [--parent-fd <descriptor>]
      [--key <name>=<descriptor>]... [--broken <how>]...
  adam-conformance fake plugin <brain|computer|microphone|screen|speaker|tools> [--broken <how>]...
  adam-conformance fake model --model-key <made-up key> [--authority <file>] [--parent-fd <descriptor>]
  adam-conformance suite <brain|command|core|files|keyboard|launcher|launcher-v1beta2|microphone|monitor|pointer|speaker|tools>
      [--setting <name>=<value>]... [--command-box yes] [--folder-shell <program>] [--model <provider>/<name>]
      [--model-key <made-up key>] [--call '<tool> <JSON object>'] [--only <part of a check's name>]
      -- <program> [<argument>]...";

#[derive(Default)]
struct Options {
    folder: Option<PathBuf>,
    keys: HashMap<String, Secret>,
    broken: Vec<String>,
    parent: Option<Parent>,
    settings: Vec<(String, String)>,
    command_box: bool,
    folder_shell: Option<PathBuf>,
    model: Option<(String, String)>,
    model_key: Option<String>,
    call: Option<(String, String)>,
    authority: Option<PathBuf>,
    only: String,
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["supervise", folder] => boxes::supervise(folder.as_ref()).map_err(FakeError::from),
        ["probe"] => suite::probe::run(),
        ["probe-v2"] => suite::probe_v2::run(),
        ["fake", "plugin", name, rest @ ..] => match (FakePlugin::named(name), options(rest)) {
            (Some(plugin), Ok(options)) => match Faults::new(options.broken, plugin.faults()) {
                Ok(faults) => plugin.run_inherited(faults),
                Err(problem) => return usage(&problem),
            },
            (None, _) => return usage("there is no such plugin"),
            (_, Err(problem)) => return usage(&problem),
        },
        ["fake", "model", rest @ ..] => match options(rest) {
            Ok(Options {
                model_key: Some(key),
                authority,
                parent,
                ..
            }) => run_model(&key, authority, parent),
            Ok(_) => return usage("--model-key is needed"),
            Err(problem) => return usage(&problem),
        },
        ["fake", part @ ("body" | "core" | "launcher"), rest @ ..] => match options(rest) {
            Ok(options) => {
                let known: &[_] = match *part {
                    "core" => &[fake::core::FAULTS],
                    "launcher" => &[fake::launcher::FAULTS],
                    _ => &[fake::core::FAULTS, fake::launcher::FAULTS],
                };
                match Faults::new(options.broken, known) {
                    Ok(faults) => {
                        run_part(part, options.folder, options.keys, options.parent, faults)
                    }
                    Err(problem) => return usage(&problem),
                }
            }
            Err(problem) => return usage(&problem),
        },
        ["suite", name, rest @ ..] => return run_suite(name, rest),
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
            "--parent-fd" => {
                let number: RawFd = value.parse().map_err(|_| "a descriptor is a number")?;
                let parent = Parent::inherited(number).map_err(|e| format!("the parent: {e}"))?;
                options.parent = Some(parent);
            }
            "--broken" => options.broken.push((*value).to_owned()),
            "--key" => {
                let (name, number) = value.split_once('=').ok_or("a key is `<name>=<number>`")?;
                let number: RawFd = number.parse().map_err(|_| "a descriptor is a number")?;
                let key = Secret::inherited(number)
                    .map_err(|error| format!("the key {name}: {error}"))?;
                options.keys.insert(name.to_owned(), key);
            }
            "--setting" => {
                let (name, value) = value
                    .split_once('=')
                    .ok_or("a setting is `<name>=<value>`")?;
                options.settings.push((name.to_owned(), value.to_owned()));
            }
            "--command-box" => options.command_box = *value == "yes",
            "--folder-shell" => options.folder_shell = Some(found(value)?),
            "--model" => {
                let (provider, name) = value
                    .split_once('/')
                    .ok_or("a model is `<provider>/<name>`")?;
                options.model = Some((provider.to_owned(), name.to_owned()));
            }
            "--model-key" => {
                if value.is_empty() {
                    return Err("a key is not empty".to_owned());
                }
                options.model_key = Some((*value).to_owned());
            }
            "--call" => {
                let (tool, arguments) = value
                    .split_once(' ')
                    .filter(|(_, arguments)| is_object(arguments))
                    .ok_or("a call is `<tool> <JSON object>`")?;
                options.call = Some((tool.to_owned(), arguments.to_owned()));
            }
            "--authority" => options.authority = Some(PathBuf::from(value)),
            "--only" => (*value).clone_into(&mut options.only),
            other => return Err(format!("{other} is not known")),
        }
    }
    Ok(options)
}

fn is_object(text: &str) -> bool {
    matches!(serde_json::from_str(text), Ok(serde_json::Value::Object(_)))
}

fn found(program: &str) -> Result<PathBuf, String> {
    std::path::absolute(program).map_err(|error| format!("{program}: {error}"))
}

fn run_suite(name: &str, words: &[&str]) -> ExitCode {
    let Some(checks) = suite::named(name) else {
        return usage("there is no such suite");
    };
    let mut halves = words.splitn(2, |word| *word == "--");
    let (before, after) = (
        halves.next().unwrap_or_default(),
        halves.next().unwrap_or_default(),
    );
    let [program, arguments @ ..] = after else {
        return usage("name the program under test after `--`");
    };
    let options = match options(before) {
        Ok(options) => options,
        Err(problem) => return usage(&problem),
    };
    if options.folder_shell.is_some() && !matches!(name, "command" | "files") {
        return usage("only the suites `command` and `files` take --folder-shell");
    }
    if (options.model.is_some() || options.model_key.is_some()) && name != "brain" {
        return usage("only the suite `brain` takes --model and --model-key");
    }
    if options.call.is_some() && name != "tools" {
        return usage("only the suite `tools` takes --call");
    }
    let subject = Subject {
        program: match found(program) {
            Ok(path) => path,
            Err(problem) => return usage(&problem),
        },
        arguments: arguments.iter().map(|&word| word.to_owned()).collect(),
        settings: options.settings,
        command_box: options.command_box,
        folder_shell: options.folder_shell,
        model: options.model,
        model_key: options.model_key,
        call: options.call,
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return usage(&error.to_string()),
    };
    match runtime.block_on(suite::run(checks, &subject, &options.only)) {
        Some(0) => ExitCode::SUCCESS,
        Some(failed) => {
            println!("{failed} failed");
            ExitCode::FAILURE
        }
        None => usage("no check has that in its name"),
    }
}

/// Serves the fake model of the suite `brain` and says on standard output where. With a file for its
/// authority it speaks TLS.
fn run_model(
    key: &str,
    authority: Option<PathBuf>,
    parent: Option<Parent>,
) -> Result<(), FakeError> {
    tokio::runtime::Runtime::new()?.block_on(async {
        let asked = stop::asked(parent)?;
        let model = match authority {
            Some(file) => {
                let (model, certificate) = suite::model::FakeModel::start_tls(key).await?;
                std::fs::write(file, certificate)?;
                model
            }
            None => suite::model::FakeModel::start(key).await?,
        };
        println!("{}", model.address());
        asked.await;
        Ok(())
    })
}

fn run_part(
    part: &str,
    folder: Option<PathBuf>,
    keys: HashMap<String, Secret>,
    parent: Option<Parent>,
    faults: Faults,
) -> Result<(), FakeError> {
    let folder = folder.ok_or_else(|| FakeError::Broken("--dir is needed".to_owned()))?;
    std::fs::create_dir_all(&folder)?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let asked = stop::asked(parent)?;
        match part {
            "core" => fake::core::run(&folder, faults, asked).await,
            "launcher" => tokio::select! {
                ended = fake::launcher::run(&folder, keys, faults) => ended,
                () = asked => Ok(()),
            },
            // The core is the one that ends the plugins, so the launcher goes on until it is over.
            _ => tokio::select! {
                ended = fake::core::run(&folder, faults.clone(), asked) => ended,
                ended = fake::launcher::run(&folder, keys, faults) => ended,
            },
        }
    })
}
