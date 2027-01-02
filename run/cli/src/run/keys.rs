//! The keys and secrets a spec names: read once from the files given for them, and handed to the
//! launcher as pipes, so that no value is on a disk, in an argument or in the environment.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, PipeReader, Read as _, Write as _};

use adam_contract::body::v1beta1::Spec;
use rustix::io::{FdFlags, fcntl_setfd};

use crate::Failure;

/// Far above any key or secret, and keeps a wrong file out of memory.
const MAX_KEY: usize = 1 << 20;

pub type Keys = BTreeMap<String, Vec<u8>>;

fn names(spec: &Spec) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for plugin in &spec.plugins {
        if !plugin.key.is_empty() {
            names.insert(plugin.key.as_str());
        }
        let boxes = plugin.r#box.iter().chain(&plugin.command_box);
        for secret in boxes.flat_map(|boxed| &boxed.secrets) {
            names.insert(secret.name.as_str());
        }
    }
    names
}

/// Reads the value of each name of the spec from the file given for it, as `<name>=<file>`. The
/// values are held, so that a file that can be read once serves each start of the launcher.
///
/// No error repeats a text that was given, other than a name the spec has: a person may have given a
/// value where a name or a file belongs.
pub fn read(spec: &Spec, given: &[&str]) -> Result<Keys, Failure> {
    let names = names(spec);
    let mut files = BTreeMap::new();
    for one in given {
        let (name, path) = one
            .split_once('=')
            .filter(|(name, path)| !name.is_empty() && !path.is_empty())
            .ok_or_else(|| Failure::new("--key wants <name>=<file>"))?;
        if !names.contains(name) {
            let have = if names.is_empty() {
                "it names none".to_owned()
            } else {
                let names: Vec<&str> = names.iter().copied().collect();
                format!("it names {}", names.join(", "))
            };
            return Err(Failure::new(format!(
                "--key: the spec names no such key or secret; {have}"
            )));
        }
        if files.insert(name, path).is_some() {
            return Err(Failure::new(format!("the key {name:?} is given twice")));
        }
    }
    let missing: Vec<String> = names
        .iter()
        .filter(|name| !files.contains_key(*name))
        .map(|name| format!("--key {name}=<file>"))
        .collect();
    if !missing.is_empty() {
        return Err(Failure::new(format!(
            "the spec names keys or secrets that were not given; add {}",
            missing.join(" ")
        )));
    }
    let mut keys = Keys::new();
    for (name, path) in files {
        let value = value(path).map_err(|why| Failure::new(format!("--key {name}: {why}")))?;
        keys.insert(name.to_owned(), value);
    }
    Ok(keys)
}

/// The path is left out of each error.
fn value(path: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|why| format!("open the file: {why}"))?;
    let mut value = Vec::new();
    file.take(MAX_KEY as u64 + 1)
        .read_to_end(&mut value)
        .map_err(|why| format!("read the file: {why}"))?;
    if value.len() > MAX_KEY {
        return Err("the file is too large for a key".to_owned());
    }
    if value.trim_ascii().is_empty() {
        return Err("the file is empty".to_owned());
    }
    Ok(value)
}

/// The reading end of a pipe that holds `value`, which a program that is started takes with it.
pub fn pipe(value: &[u8]) -> io::Result<PipeReader> {
    let (read, mut write) = io::pipe()?;
    fcntl_setfd(&read, FdFlags::empty())?;
    let value = value.to_vec();
    std::thread::spawn(move || {
        // A reader that ends early closes the pipe, and the launcher reports what it lacks.
        let _ = write.write_all(&value);
    });
    Ok(read)
}

#[cfg(test)]
mod tests {
    use adam_contract::body::v1beta1::Plugin;
    use adam_contract::core::v1beta1::{Box, Secret};

    use super::*;

    #[test]
    fn a_secret_of_a_box_for_commands_is_asked_for() {
        let spec = Spec {
            plugins: vec![Plugin {
                command_box: Some(Box {
                    secrets: vec![Secret {
                        name: "token".to_owned(),
                        ..Secret::default()
                    }],
                    ..Box::default()
                }),
                ..Plugin::default()
            }],
            ..Spec::default()
        };

        assert!(names(&spec).contains("token"));
    }

    #[test]
    fn what_was_given_for_a_key_is_not_shown() {
        let spec = Spec {
            plugins: vec![Plugin {
                key: "model".to_owned(),
                ..Plugin::default()
            }],
            ..Spec::default()
        };
        // A value where a name, or the name of a file, belongs.
        for given in ["sk-SECRET", "model=sk-SECRET", "sk-SECRET=", "sk-SECRET=x"] {
            let why = read(&spec, &[given]).map(|_| ()).expect_err(given);
            assert!(!why.to_string().contains("SECRET"), "{given}: {why}");
        }
    }
}
