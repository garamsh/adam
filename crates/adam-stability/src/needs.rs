//! What a row needs that is not Adam's test code: the programs of a body, and what the tests cannot
//! make themselves. A row that lacks one fails and names it; none is skipped.

use std::fmt;
use std::path::{Path, PathBuf};

/// What is not there.
#[derive(Clone, PartialEq, Eq)]
pub struct Missing(pub Vec<String>);

impl fmt::Display for Missing {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("cannot run, missing:")?;
        self.0.iter().try_for_each(|one| write!(out, "\n  - {one}"))
    }
}

/// A test that returns an error prints this form of it, so it is the readable one.
impl fmt::Debug for Missing {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, out)
    }
}

impl std::error::Error for Missing {}

/// The programs of a body, each the executable that its variable names. The tests build none of
/// them, so what runs is what the caller built, stop points and all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Programs {
    /// The command line.
    pub adam: PathBuf,
    /// The core.
    pub core: PathBuf,
    /// The launcher.
    pub launcher: PathBuf,
    /// The PC sandbox connection.
    pub sandbox: PathBuf,
    /// The brain for LLM APIs.
    pub brain: PathBuf,
    /// The MICA connection.
    pub mica: PathBuf,
    /// The tool server connection.
    pub tools: PathBuf,
    /// The fake of MICA's node API, `crates/adam-mica/examples/fake-node.rs`.
    pub fake_node: PathBuf,
}

/// The variable of each program, in the order of the fields.
const PROGRAMS: [(&str, &str); 8] = [
    ("ADAM_TEST_ADAM", "adam"),
    ("ADAM_TEST_CORE", "adam-core"),
    ("ADAM_TEST_LAUNCHER", "adam-launcher"),
    ("ADAM_TEST_SANDBOX", "adam-sandbox"),
    ("ADAM_TEST_BRAIN", "adam-brain-llm"),
    ("ADAM_TEST_MICA", "adam-mica"),
    ("ADAM_TEST_TOOLS", "adam-tools"),
    ("ADAM_TEST_FAKE_NODE", "fake-node"),
];

impl Programs {
    /// The programs that the variables of this process name.
    pub fn given() -> Result<Programs, Missing> {
        Programs::from(|variable| std::env::var_os(variable).map(PathBuf::from))
    }

    /// The programs that `path_of` names by their variables, or every one that is not there.
    pub fn from(path_of: impl Fn(&str) -> Option<PathBuf>) -> Result<Programs, Missing> {
        let mut missing = Vec::new();
        let mut paths = PROGRAMS.map(|(variable, name)| {
            let path = path_of(variable).filter(|path| path.is_file());
            // A spec takes a path relative to its own folder, which is not where this one was
            // written from.
            let path = path.and_then(|path| std::path::absolute(path).ok());
            if path.is_none() {
                missing.push(format!(
                    "the program {name}: {variable} does not name its executable"
                ));
            }
            path.unwrap_or_default()
        });
        if !missing.is_empty() {
            return Err(Missing(missing));
        }
        let mut next = paths.iter_mut().map(std::mem::take);
        let mut take = || next.next().unwrap_or_default();
        Ok(Programs {
            adam: take(),
            core: take(),
            launcher: take(),
            sandbox: take(),
            brain: take(),
            mica: take(),
            tools: take(),
            fake_node: take(),
        })
    }
}

/// The file name of a program, by which its processes are found.
pub fn name_of(program: &Path) -> &str {
    program
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_program_that_is_not_given_is_named_with_its_variable() {
        let missing = Programs::from(|_| None).unwrap_err().0;

        assert_eq!(missing.len(), PROGRAMS.len());
        assert_eq!(
            missing[1],
            "the program adam-core: ADAM_TEST_CORE does not name its executable"
        );
    }

    #[test]
    fn a_path_without_a_file_is_not_taken() {
        let here = std::env::current_exe().unwrap();

        let missing = Programs::from(|variable| {
            Some(if variable == "ADAM_TEST_BRAIN" {
                PathBuf::from("/nowhere/brain")
            } else {
                here.clone()
            })
        })
        .unwrap_err()
        .0;

        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("ADAM_TEST_BRAIN"));
    }

    #[test]
    fn each_variable_gives_its_own_program() {
        let folder = std::env::temp_dir().join(format!("adam-given-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (variable, _) in PROGRAMS {
            std::fs::write(folder.join(variable), "").unwrap();
        }

        let given = Programs::from(|variable| Some(folder.join(variable))).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();

        let names = [
            &given.adam,
            &given.core,
            &given.launcher,
            &given.sandbox,
            &given.brain,
            &given.mica,
            &given.tools,
            &given.fake_node,
        ]
        .map(|path| name_of(path).to_owned());
        assert_eq!(names, PROGRAMS.map(|(variable, _)| variable.to_owned()));
    }
}
