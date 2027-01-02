//! The environments are those of the Go launcher: `environment.json` is written and checked by
//! `internal/launcher`.

use std::collections::BTreeMap;

use adam_launcher::{Reach, Secret, command, plugin};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vector {
    hosts: bool,
    secrets: Option<Vec<Held>>,
    own: Option<BTreeMap<String, String>>,
    plugin: Vec<String>,
    command: Vec<String>,
}

#[derive(Deserialize)]
struct Held {
    name: String,
    placeholder: String,
    sent: bool,
}

#[test]
fn the_environments_are_those_of_the_go_launcher() {
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("environment.json")).expect("the file of Go is read");
    assert!(!vectors.is_empty());
    for vector in vectors {
        let secrets: Vec<Secret<'_>> = vector
            .secrets
            .iter()
            .flatten()
            .map(|s| Secret {
                name: &s.name,
                placeholder: &s.placeholder,
                sent: s.sent,
            })
            .collect();
        let reach = Reach {
            hosts: vector.hosts,
            secrets: &secrets,
        };
        assert_eq!(plugin(reach, "/run/adam/plugin-ca.pem"), vector.plugin);
        let made = command(reach, &vector.own.unwrap_or_default()).expect("variables");
        assert_eq!(made, vector.command);
    }
}

#[test]
fn a_name_that_is_no_variable_is_refused() {
    for (name, value) in [("", "v"), ("a=b", "v"), ("a\0", "v"), ("a", "v\0")] {
        let own = BTreeMap::from([(name.to_owned(), value.to_owned())]);
        assert!(
            command(Reach::default(), &own).is_err(),
            "{name:?}={value:?}"
        );
    }
}
