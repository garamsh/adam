//! What a long run is measured by: memory, open files and disk use of a body, which have to level
//! off.

use std::fs;
use std::io;
use std::path::Path;

/// Whether the samples level off: the mean of the last quarter is at most a fifth above that of the
/// second. The first quarter is left out as the start.
pub fn levels_off(samples: &[u64]) -> bool {
    let quarter = samples.len() / 4;
    if quarter == 0 {
        return false;
    }
    let mean = |part: &[u64]| part.iter().sum::<u64>() / part.len() as u64;
    let early = mean(&samples[quarter..2 * quarter]);
    mean(&samples[samples.len() - quarter..]) <= early + early / 5
}

/// The resident memory in KiB and the open files of one process.
pub fn process(pid: i32) -> io::Result<(u64, u64)> {
    let folder = Path::new("/proc").join(pid.to_string());
    let memory = fs::read_to_string(folder.join("status"))?
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    Ok((memory, fs::read_dir(folder.join("fd"))?.count() as u64))
}

/// The command line of a process, and its name, state and parent for one that has none left.
pub fn describe(pid: i32) -> String {
    let folder = Path::new("/proc").join(pid.to_string());
    let status = fs::read_to_string(folder.join("status")).unwrap_or_default();
    let line = fs::read(folder.join("cmdline")).unwrap_or_default();
    let mut parts: Vec<&str> = status
        .lines()
        .filter(|line| {
            ["Name:", "State:", "PPid:"]
                .iter()
                .any(|one| line.starts_with(one))
        })
        .collect();
    let line = String::from_utf8_lossy(&line).replace('\0', " ");
    parts.push(&line);
    parts.join(" ")
}

/// The bytes of the files below `folder`. One that goes away while it is looked at counts nothing.
pub fn disk(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(of) if of.is_dir() => disk(&entry.path()),
            Ok(of) if of.is_file() => of.len(),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_described() {
        let own = describe(i32::try_from(std::process::id()).unwrap());

        assert!(own.contains("Name:") && own.contains("PPid:"), "{own}");
        assert!(own.contains("adam_stability"), "{own}");
    }

    #[test]
    fn use_that_keeps_growing_does_not_level_off() {
        let growing: Vec<u64> = (1..=40).map(|one| one * 100).collect();

        assert!(!levels_off(&growing));
    }

    #[test]
    fn use_that_stays_after_the_start_levels_off() {
        let mut steady = vec![1000; 40];
        steady[0] = 10;

        assert!(levels_off(&steady));
    }

    #[test]
    fn too_few_samples_tell_nothing() {
        assert!(!levels_off(&[1, 1, 1]));
    }
}
