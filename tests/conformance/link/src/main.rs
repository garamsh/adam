//! `adam-conformance-link suite <side> -- <program>` checks a program, and `fake <side> [--broken <how>]` is
//! one to check. A side is `device`, `user` or `core`.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use adam_conformance_link::check::Check;
use adam_conformance_link::fake::{brain, core, device, user};
use adam_conformance_link::subject::Subject;
use adam_conformance_link::way::Way;
use adam_conformance_link::{inherited, kind, suite};

const USAGE: &str = "usage:
  adam-conformance-link suite device|user|core [--only <words>] -- <program> [argument..]
  adam-conformance-link fake device|user|core [--broken <how>] --dir <folder>
  adam-conformance-link fake brain
  adam-conformance-link kind";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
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

fn core_side(broken: Option<core::Broken>) -> ExitCode {
    run(|room| core::run(room, inherited::second_way()?, broken))
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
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
    let chosen: Vec<_> = checks.iter().filter(|c| c.name.contains(only)).collect();
    let mut failed = 0;
    for check in &chosen {
        match check.pass(&subject) {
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
