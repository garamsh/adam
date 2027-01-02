//! The suite of the kind `skills` against the fake: it passes, and each of its faults is caught by the check of
//! its rule.

use std::collections::BTreeMap;
use std::path::Path;

use adam_conformance_link::fake::skills::Broken;
use adam_conformance_link::part::Part;
use adam_conformance_link::suite::skills::CHECKS;

fn fake(arguments: &[&str]) -> Part {
    Part {
        program: Path::new(env!("CARGO_BIN_EXE_adam-conformance-link")).to_owned(),
        arguments: ["fake", "skills"]
            .iter()
            .chain(arguments)
            .map(ToString::to_string)
            .collect(),
        settings: BTreeMap::new(),
        folder_shell: None,
    }
}

fn rule(broken: Broken) -> &'static str {
    match broken {
        Broken::HidesUnread | Broken::UnreadIsMissing => {
            "what cannot be read is told and is not said to be missing"
        }
        Broken::FollowsLinks => "a link out of the source is not followed",
        Broken::CutsSilently => "a text that is cut says how much was left out",
        Broken::NeverRenews => "the list is told anew when a skill changes",
    }
}

#[test]
fn the_fake_passes_every_check() {
    let part = fake(&[]);
    let failed: Vec<String> = CHECKS
        .iter()
        .filter_map(|check| {
            let why = check.pass(&part).err()?;
            Some(format!("{}: {}", check.name, why.0))
        })
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn each_fault_is_caught_by_the_check_of_its_rule() {
    let passed: Vec<&str> = Broken::ALL
        .iter()
        .filter(|(name, broken)| {
            let part = fake(&["--broken", name]);
            let check = CHECKS.iter().find(|check| check.name == rule(*broken));
            check.is_none_or(|check| check.pass(&part).is_ok())
        })
        .map(|(name, _)| *name)
        .collect();
    assert!(passed.is_empty(), "not caught: {passed:?}");
}
