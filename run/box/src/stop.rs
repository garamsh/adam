//! The places at which a crash could matter. A build with the `stop-points` feature can be stopped at
//! each, for tests of what a death leaves; `stop-points` beside this crate lists the names. A build
//! without it has no code for that.

use std::path::Path;

/// Says in which folder the file `stop-at` is.
pub fn watch(folder: &Path) {
    #[cfg(feature = "stop-points")]
    points::watch(folder);
    #[cfg(not(feature = "stop-points"))]
    let _ = folder;
}

/// A place of the list. The process stops when it comes there for the time that the file `stop-at`
/// names: `<point> <how many times>`.
pub fn at(point: &str) {
    #[cfg(feature = "stop-points")]
    points::at(point);
    #[cfg(not(feature = "stop-points"))]
    let _ = point;
}

#[cfg(feature = "stop-points")]
mod points {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    #[derive(Default)]
    struct Places {
        folder: Option<PathBuf>,
        passes: HashMap<String, u32>,
    }

    static PLACES: Mutex<Option<Places>> = Mutex::new(None);

    pub(super) fn watch(folder: &Path) {
        let mut places = PLACES.lock().unwrap_or_else(PoisonError::into_inner);
        places.get_or_insert_default().folder = Some(folder.to_owned());
    }

    /// Whether the line names this pass.
    fn names(line: &str, point: &str, pass: u32) -> bool {
        line.split_whitespace()
            .eq([point, pass.to_string().as_str()])
    }

    pub(super) fn at(point: &str) {
        let (folder, pass) = {
            let mut places = PLACES.lock().unwrap_or_else(PoisonError::into_inner);
            let places = places.get_or_insert_default();
            let pass = places.passes.entry(point.to_owned()).or_default();
            *pass += 1;
            let pass = *pass;
            (places.folder.clone(), pass)
        };
        let Some(folder) = folder else { return };
        let asked = || {
            std::fs::read_to_string(folder.join("stop-at"))
                .is_ok_and(|line| names(&line, point, pass))
        };
        if !asked() {
            return;
        }
        if std::process::id() != 1 {
            // To this thread, so that it does not go on before all have stopped. It cannot fail for
            // a signal that exists.
            let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGSTOP);
            return;
        }
        // The kernel lets no signal from its own box stop the first process. It says where it is and
        // waits until the file that asked is gone.
        let _ = std::fs::write(folder.join("stopped-at"), format!("{point} {pass}\n"));
        while asked() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Every call of `stop::at` in the sources below `folder`.
    fn called(folder: &Path, found: &mut Vec<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                called(&path, found)?;
                continue;
            }
            let source = std::fs::read_to_string(&path)?;
            for (_, rest) in source
                .match_indices("stop::at(\"")
                .map(|(i, m)| source.split_at(i + m.len()))
            {
                found.extend(rest.split_once('"').map(|(point, _)| point.to_owned()));
            }
        }
        Ok(())
    }

    #[test]
    fn the_list_holds_each_stop_point_of_the_code_once() -> std::io::Result<()> {
        let mut found = Vec::new();
        called(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        )?;
        found.retain(|point| !point.is_empty());
        found.sort();
        assert_eq!(
            found,
            include_str!("../stop-points").lines().collect::<Vec<_>>()
        );
        Ok(())
    }
}
