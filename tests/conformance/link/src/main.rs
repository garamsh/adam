//! `adam-conformance-link suite <side> -- <program>` checks a program, and `fake <side> [--broken <how>]` is
//! one to check. A side is `device`, `user` or `core`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use adam_conformance_link::check::Check;
use adam_conformance_link::fake::{brain, core, device, model, skills, user};
use adam_conformance_link::part::Part;
use adam_conformance_link::subject::Subject;
use adam_conformance_link::way::Way;
use adam_conformance_link::{inherited, kind, suite};

const USAGE: &str = "usage:
  adam-conformance-link suite device|user|core [--only <words>] -- <program> [argument..]
  adam-conformance-link suite command|files|tools|skills [--only <words>] [--setting <name>=<value>]..
      [--folder-shell <program>] -- <program> [argument..]
  adam-conformance-link fake device|user|core [--broken <how>] --dir <folder>
  adam-conformance-link fake brain
  adam-conformance-link fake skills [--broken <how>]
  adam-conformance-link fake model --model-key <key>
  adam-conformance-link kind";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["suite", "command", rest @ ..] => kind(&suite::command::CHECKS, rest),
        ["suite", "files", rest @ ..] => kind(&suite::files::CHECKS, rest),
        ["suite", "tools", rest @ ..] => kind(&suite::tools::CHECKS, rest),
        ["suite", "skills", rest @ ..] => kind(&suite::skills::CHECKS, rest),
        ["suite", side, rest @ ..] => {
            let checks: &[Check] = match *side {
                "device" => &suite::device::CHECKS,
                "user" => &suite::user::CHECKS,
                "core" => &suite::core::CHECKS,
                _ => return usage(),
            };
            match rest {
                ["--", program, rest @ ..] => check(checks, "", program, rest),
                ["--only", only, "--", program, rest @ ..] => check(checks, only, program, rest),
                _ => usage(),
            }
        }
        ["fake", "device", "--dir", dir] => device_side(dir, None),
        ["fake", "device", "--broken", how, "--dir", dir] => match named(&device::Broken::ALL, how)
        {
            Ok(broken) => device_side(dir, Some(broken)),
            Err(code) => code,
        },
        ["fake", "user", "--dir", _] => run(|way| user::run(way, None)),
        ["fake", "user", "--broken", how, "--dir", _] => match named(&user::Broken::ALL, how) {
            Ok(broken) => run(|way| user::run(way, Some(broken))),
            Err(code) => code,
        },
        ["fake", "brain"] => brain_side(),
        ["fake", "skills"] => skills_side(None),
        ["fake", "skills", "--broken", how] => match named(&skills::Broken::ALL, how) {
            Ok(broken) => skills_side(Some(broken)),
            Err(code) => code,
        },
        ["fake", "model", "--model-key", key] => model_side(key),
        ["kind"] => match std::io::stdout().write_all(kind::PACKAGE) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        ["fake", "core", "--dir", _] => core_side(None),
        ["fake", "core", "--broken", how, "--dir", _] => match named(&core::Broken::ALL, how) {
            Ok(broken) => core_side(Some(broken)),
            Err(code) => code,
        },
        _ => usage(),
    }
}

fn brain_side() -> ExitCode {
    let run = || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async { brain::run(inherited::link()?).await })
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn skills_side(broken: Option<skills::Broken>) -> ExitCode {
    let run = || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async { skills::run(inherited::link()?, broken).await })
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Prints where the fake model listens, and serves until the process is ended.
fn model_side(key: &str) -> ExitCode {
    let run = || -> std::io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let model = model::FakeModel::start(key).await?;
            writeln!(std::io::stdout(), "{}", model.address())?;
            std::future::pending().await
        })
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn core_side(broken: Option<core::Broken>) -> ExitCode {
    run(|room| core::run(room, inherited::second_way()?, broken))
}

fn usage() -> ExitCode {
    // A release ships this program under another name, and the usage names the one that was started.
    let started = std::env::args_os().next().map(PathBuf::from);
    let name = started.as_deref().and_then(Path::file_name);
    let name = name.map_or("adam-conformance-link".into(), OsStr::to_string_lossy);
    eprintln!("{}", USAGE.replace("adam-conformance-link", &name));
    ExitCode::from(2)
}

fn named<T: Copy>(all: &[(&str, T)], how: &str) -> Result<T, ExitCode> {
    let found = all.iter().find(|(name, _)| *name == how);
    found.map(|(_, broken)| *broken).ok_or_else(|| {
        let known: Vec<_> = all.iter().map(|(name, _)| *name).collect();
        eprintln!("no such fault: {how}. Known are {}", known.join(", "));
        ExitCode::from(2)
    })
}

fn device_side(dir: &str, broken: Option<device::Broken>) -> ExitCode {
    run(|way| device::run(way, &PathBuf::from(dir), broken))
}

fn check(checks: &[Check], only: &str, program: &str, arguments: &[&str]) -> ExitCode {
    let subject = Subject {
        program: PathBuf::from(program),
        arguments: arguments.iter().map(ToString::to_string).collect(),
    };
    report(checks, only, &subject)
}

/// A suite of a common kind, whose program is started as a part.
fn kind(checks: &[Check<Part>], mut rest: &[&str]) -> ExitCode {
    let mut only = "";
    let mut folder_shell = None;
    let mut settings = BTreeMap::new();
    loop {
        match rest {
            ["--only", words, after @ ..] => (only, rest) = (words, after),
            ["--folder-shell", shell, after @ ..] => {
                folder_shell = Some(PathBuf::from(shell));
                rest = after;
            }
            ["--setting", setting, after @ ..] => {
                let Some((name, value)) = setting.split_once('=') else {
                    return usage();
                };
                settings.insert(name.to_owned(), value.to_owned());
                rest = after;
            }
            ["--", program, arguments @ ..] => {
                let part = Part {
                    program: PathBuf::from(program),
                    arguments: arguments.iter().map(ToString::to_string).collect(),
                    settings,
                    folder_shell,
                };
                return report_part(checks, only, &part);
            }
            _ => return usage(),
        }
    }
}

/// A part whose folder is elsewhere has no launcher's box, and the checks of one are not run.
fn report_part(checks: &[Check<Part>], only: &str, part: &Part) -> ExitCode {
    if part.folder_shell.is_none() {
        return report(checks, only, part);
    }
    let (of_a_box, others): (Vec<_>, Vec<_>) = checks
        .iter()
        .copied()
        .partition(|check| suite::files::OF_A_BOX.contains(&check.name));
    for check in of_a_box.iter().filter(|c| c.name.contains(only)) {
        println!("skipped {}: it is a rule of a box", check.name);
    }
    report(&others, only, part)
}

fn report<S>(checks: &[Check<S>], only: &str, subject: &S) -> ExitCode {
    let chosen: Vec<_> = checks.iter().filter(|c| c.name.contains(only)).collect();
    let mut failed = 0;
    for check in &chosen {
        match check.pass(subject) {
            Ok(()) => println!("passed  {}", check.name),
            Err(why) => {
                failed += 1;
                println!("failed  {}: {}", check.name, why.0);
            }
        }
    }
    println!("{} checks, {failed} failed", chosen.len());
    match failed == 0 && !chosen.is_empty() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

fn run(fake: impl FnOnce(Way) -> std::io::Result<()>) -> ExitCode {
    match inherited::way().and_then(fake) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
