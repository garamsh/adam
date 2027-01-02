//! `adam-conformance-link suite device -- <program>` checks a program, and `fake device [--broken <how>]` is
//! one to check.

use std::path::PathBuf;
use std::process::ExitCode;

use adam_conformance_link::check::Check;
use adam_conformance_link::fake::device;
use adam_conformance_link::subject::Subject;
use adam_conformance_link::{inherited, suite};

const USAGE: &str = "usage:
  adam-conformance-link suite device [--only <words>] -- <program> [argument..]
  adam-conformance-link fake device [--broken <how>] --dir <folder>";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["suite", "device", "--", program, rest @ ..] => {
            check(&suite::device::CHECKS, "", program, rest)
        }
        ["suite", "device", "--only", only, "--", program, rest @ ..] => {
            check(&suite::device::CHECKS, only, program, rest)
        }
        ["fake", "device", "--dir", dir] => fake(dir, None),
        ["fake", "device", "--broken", how, "--dir", dir] => {
            match device::Broken::ALL.iter().find(|(name, _)| name == how) {
                Some((_, broken)) => fake(dir, Some(*broken)),
                None => {
                    let known: Vec<_> = device::Broken::ALL.iter().map(|(name, _)| *name).collect();
                    eprintln!("no such fault: {how}. Known are {}", known.join(", "));
                    ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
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

fn fake(dir: &str, broken: Option<device::Broken>) -> ExitCode {
    match inherited::way().and_then(|way| device::run(way, &PathBuf::from(dir), broken)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
