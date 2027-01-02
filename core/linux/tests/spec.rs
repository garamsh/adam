//! A spec is read as it is meant, and what does not hold is refused with what to write.

use adam_contract::body::v1beta1::{Brain, Host, Plugin, Route, Spec, plugin::Role};
use adam_core_linux::body::spec::{Uses, read};
use prost::Message;

fn plugin(name: &str, key: &str, uses: &[(&str, &str)]) -> Plugin {
    Plugin {
        name: name.to_owned(),
        key: key.to_owned(),
        remembers: !key.is_empty(),
        uses: uses
            .iter()
            .map(|(word, part)| ((*word).to_owned(), (*part).to_owned()))
            .collect(),
        ..Plugin::default()
    }
}

fn spec(plugins: Vec<Plugin>) -> Spec {
    Spec {
        name: "demo".to_owned(),
        plugins,
        ..Spec::default()
    }
}

fn refused(spec: &Spec) -> String {
    match read(&spec.encode_to_vec()) {
        Ok(_) => panic!("the spec was taken"),
        Err(why) => why,
    }
}

#[test]
fn an_internet_that_is_shut_is_not_dropped() {
    let mut spec = spec(vec![plugin("llm", "model", &[])]);
    assert!(!read(&spec.encode_to_vec()).unwrap().internet_limited);
    let open = read(&spec.encode_to_vec()).unwrap().parts;
    spec.internet_limited = true;
    let shut = read(&spec.encode_to_vec()).unwrap();
    assert!(shut.internet_limited);
    assert!(shut.parts[0].internet_limited);
    // A part that runs is kept only while its spec says the same of it.
    assert_ne!(open, shut.parts);
}

#[test]
fn one_brain_says_nothing_about_joining() {
    let spec = spec(vec![plugin("llm", "model", &[]), plugin("desk", "", &[])]);
    let body = read(&spec.encode_to_vec()).unwrap();
    assert_eq!(body.talks.as_deref(), Some("llm"));
    assert!(body.parts.iter().all(|part| part.uses == Uses::All));
}

#[test]
fn where_one_part_names_what_it_uses_the_others_use_only_what_they_name() {
    let mut spec = spec(vec![
        plugin("body", "", &[]),
        plugin("think", "model", &[("hand", "body"), ("arm", "body")]),
        plugin("talk", "model", &[]),
    ]);
    spec.host = Some(Host {
        to: "talk".to_owned(),
        trusted_sources: vec!["person".to_owned()],
        from: "body".to_owned(),
    });
    let body = read(&spec.encode_to_vec()).unwrap();
    assert_eq!(body.talks.as_deref(), Some("talk"));
    assert_eq!(body.trusted_sources, ["person"]);
    let word = |word: &str| (word.to_owned(), "body".to_owned());
    assert_eq!(body.parts[0].uses, Uses::Of(Vec::new()));
    assert_eq!(
        body.parts[1].uses,
        Uses::Of(vec![word("arm"), word("hand")])
    );
}

#[test]
fn an_old_form_is_refused_with_what_to_write() {
    let mut brain = plugin("llm", "", &[]);
    brain.role = Some(Role::Brain(Brain::default()));
    let mut spec = spec(vec![brain]);
    spec.routes = vec![Route::default()];
    let why = refused(&spec);
    assert!(
        why.contains("routes is the old form: under `uses`"),
        "{why}"
    );
    assert!(
        why.contains("plugins[0].brain is the old form: write `remembers`, `key` and `settings`"),
        "{why}"
    );
}

#[test]
fn what_does_not_join_is_refused_with_both_names() {
    let spec = spec(vec![
        plugin("think", "model", &[("eye", "sight"), ("me", "think")]),
        plugin("talk", "model", &[]),
    ]);
    let why = refused(&spec);
    assert!(
        why.contains("of `think` names `sight`, which is no plugin"),
        "{why}"
    );
    assert!(why.contains("names the part itself"), "{why}");
    assert!(
        why.contains("host.to is not said: write `think` or `talk`"),
        "{why}"
    );
}

#[test]
fn the_boxes_for_commands_are_one_plugin_s() {
    let opens = |name: &str| Plugin {
        command_box: Some(Default::default()),
        ..plugin(name, "", &[])
    };
    let why = refused(&spec(vec![opens("shell"), opens("other")]));
    assert!(
        why.contains("plugins[1].command_box `shell` has one already"),
        "{why}"
    );
}

#[test]
fn what_is_said_is_taken_from_a_part_of_the_spec() {
    let mut spec = spec(vec![plugin("think", "model", &[])]);
    spec.host = Some(Host {
        from: "screen".to_owned(),
        ..Host::default()
    });
    let why = refused(&spec);
    assert!(
        why.contains("host.from names `screen`, which is no plugin"),
        "{why}"
    );
}

#[test]
fn a_field_that_is_not_known_is_refused() {
    let mut bytes = spec(Vec::new()).encode_to_vec();
    // Field 99, a varint.
    bytes.extend([0x98, 0x06, 0x01]);
    let why = read(&bytes).err().unwrap();
    assert!(why.contains("#99 is not known"), "{why}");
}

/// A brain is known by what the spec says of it, not by a key: one with a model of its own names none.
#[test]
fn the_host_talks_with_the_part_that_remembers_and_not_with_the_one_with_a_key() {
    let keyless = Plugin {
        remembers: true,
        ..plugin("llm", "", &[])
    };
    let keyed = Plugin {
        remembers: false,
        ..plugin("painter", "images", &[])
    };
    let mut told = spec(vec![keyed, keyless]);
    told.host = None;
    let body = read(&told.encode_to_vec()).unwrap();
    assert_eq!(body.talks.as_deref(), Some("llm"));
}
