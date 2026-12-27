//! What a row needs that is not Adam's test code: the programs of a body, and what the tests cannot
//! make themselves. A row that lacks one fails and names it; none is skipped.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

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

/// The programs of a body, laid out as an installation: `bin/adam`, and the rest in
/// `libexec/adam/`, where the command line looks for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Programs {
    /// The command line.
    pub adam: PathBuf,
}

/// Where each program comes from, and the issue that brings it.
const PROGRAMS: [(&str, &str, &str); 5] = [
    ("adam", "cmd/adam", "#18"),
    ("adam-core", "crates/adam-core", "#3"),
    ("adam-launcher", "cmd/adam-launcher", "#4"),
    ("adam-sandbox", "cmd/adam-sandbox", "#4"),
    ("adam-brain-llm", "cmd/adam-brain-llm", "#5"),
];

/// The programs whose source the repository at `root` does not hold.
pub fn absent(root: &Path) -> Vec<String> {
    PROGRAMS
        .iter()
        .filter(|(_, source, _)| !root.join(source).is_dir())
        .map(|(name, source, issue)| format!("the program {name}: no {source} ({issue})"))
        .collect()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

impl Programs {
    /// Builds the programs, once for the test binary.
    pub fn build() -> Result<Programs, Missing> {
        static BUILT: OnceLock<Result<Programs, Missing>> = OnceLock::new();
        BUILT.get_or_init(|| build(&root())).clone()
    }
}

fn build(root: &Path) -> Result<Programs, Missing> {
    let mut missing = absent(root);
    if !missing.is_empty() {
        // The fake model is named with them, so that one reading of the output tells all.
        missing.extend(crate::fake::MISSING.map(str::to_owned));
        return Err(Missing(missing));
    }
    let out = root.join("target/adam-stability");
    let libexec = out.join("libexec/adam");
    let adam = out.join("bin/adam");
    let run = |command: &mut Command| match command.current_dir(root).status() {
        Ok(status) if status.success() => Ok(()),
        other => Err(Missing(vec![format!(
            "a build: {command:?} gave {other:?}"
        )])),
    };
    for (name, source, _) in PROGRAMS {
        let to = if name == "adam" {
            adam.clone()
        } else {
            libexec.join(name)
        };
        if source.starts_with("cmd/") {
            run(Command::new("go")
                .args(["build", "-o"])
                .arg(&to)
                .arg(format!("./{source}")))?;
        } else {
            let target = out.join("cargo");
            run(Command::new("cargo")
                .args(["build", "--locked", "-p", name, "--target-dir"])
                .arg(&target))?;
            let built = target.join("debug").join(name);
            std::fs::create_dir_all(&libexec)
                .and_then(|()| std::fs::copy(&built, &to).map(drop))
                .map_err(|error| Missing(vec![format!("the program {name}: {error}")]))?;
        }
    }
    Ok(Programs { adam })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_without_its_source_is_named_with_its_issue() {
        let missing = absent(Path::new("/nowhere"));

        assert_eq!(missing.len(), PROGRAMS.len());
        assert_eq!(
            missing[1],
            "the program adam-core: no crates/adam-core (#3)"
        );
    }
}
