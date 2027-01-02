//! `adam run`: reads the spec and the keys, and holds the body until it is stopped.

mod keys;
mod logs;
mod places;
mod process;
mod supervise;

use std::fs;
use std::path::{self, Path, PathBuf};

use supervise::Programs;

use crate::arguments::Flag;
use crate::specfile::{self, Machine};
use crate::{App, Failure};

impl App {
    pub(crate) async fn run_body(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let libexec = self.libexec();
        let default = |what: &str, name: &str| {
            format!(
                "{what} (default {:?})",
                libexec.join(name).to_string_lossy()
            )
        };
        let core = default("the core's program", "adam-core-linux");
        let launcher = default("the launcher's program", "adam-launcher");
        let flags = [
            Flag {
                name: "bwrap",
                value: Some("string"),
                help: "the bubblewrap that makes the boxes; empty: the one that came with adam, else the system's",
            },
            Flag {
                name: "core",
                value: Some("string"),
                help: &core,
            },
            Flag {
                name: "keep-for",
                value: Some("seconds"),
                help: "for how many seconds what is kept of a finished command and of a call stays; 0: 7 days",
            },
            Flag {
                name: "key",
                value: Some("value"),
                help: "a key or secret the spec names, as <name>=<file>",
            },
            Flag {
                name: "launcher",
                value: Some("string"),
                help: &launcher,
            },
        ];
        let given = self.parse("run", &flags, arguments)?;
        let kept_for: i64 = given.value("keep-for").parse().unwrap_or(0);
        let [file] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        if kept_for < 0 {
            return Err(Failure::usage());
        }
        let machine = Machine {
            home: self.home.clone(),
            libexec: libexec.clone(),
        };
        let spec = specfile::read(Path::new(file), &machine)
            .map_err(|why| Failure::new(format!("read the spec {file}: {why}")))?;
        let keys = keys::read(&spec, &given.all("key"))?;
        let folder = self.folder(&spec.name)?;
        places::check(&spec, folder.path.parent().unwrap_or(&folder.path))?;

        // A bare name would be looked for here by one call and in PATH by the other.
        let program = |flag: &str, name: &str| {
            if given.given(flag) {
                absolute(Path::new(given.value(flag)))
            } else {
                Ok(libexec.join(name))
            }
        };
        let programs = Programs {
            core: program("core", "adam-core-linux")?,
            launcher: program("launcher", "adam-launcher")?,
            bubblewrap: self.bubblewrap(given.value("bwrap"))?,
            kept_for,
        };
        self.supervise(&folder, &spec, keys, programs).await
    }

    /// Where the programs that came with this one are.
    fn libexec(&self) -> PathBuf {
        let bin = self.executable.parent().unwrap_or(Path::new("/"));
        bin.parent().unwrap_or(bin).join("libexec").join("adam")
    }

    /// The bubblewrap that the launcher is told of, and nothing where it looks for the system's
    /// itself. A package has its own copy only where `AppArmor` asks for one.
    fn bubblewrap(&mut self, given: &str) -> Result<Option<PathBuf>, Failure> {
        if !given.is_empty() {
            return absolute(Path::new(given)).map(Some);
        }
        let own = self.libexec().join("bwrap");
        if !own.exists() {
            return Ok(None);
        }
        // It is a copy that the package makes again after each update, unless one stopped midway.
        let same = matches!(
            (fs::read(&own), fs::read(&self.bubblewrap)),
            (Ok(one), Ok(other)) if one == other
        );
        if !same {
            writeln!(
                self.err,
                "Warning: {own} is not the same as {system}, so the boxes may lack a security update. `sudo dpkg --configure -a` or installing adam again makes it the same.",
                own = own.display(),
                system = self.bubblewrap.display()
            )?;
        }
        Ok(Some(own))
    }
}

fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    path::absolute(path)
        .map_err(|why| Failure::new(format!("find the program {}: {why}", path.display())))
}
