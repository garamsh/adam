//! What is refused of a start before anything is touched.

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2::StartPlugin;
use adam_launcher::{Secrets, check_start, is_plugin_name, new_door};
use zeroize::Zeroizing;

const HOST: &str = "api.example.com:443";

fn given() -> Secrets {
    [("token", "value"), ("model", "key")]
        .map(|(name, value)| (name.to_owned(), Zeroizing::new(value.as_bytes().to_vec())))
        .into()
}

fn secret(name: &str, placeholder: &str) -> core::Secret {
    core::Secret {
        name: name.to_owned(),
        hosts: vec![HOST.to_owned()],
        placeholder: placeholder.to_owned(),
    }
}

fn holding(secrets: Vec<core::Secret>) -> core::Box {
    core::Box {
        hosts: vec![HOST.to_owned()],
        secrets,
        ..core::Box::default()
    }
}

fn start(plugin: &str) -> StartPlugin {
    StartPlugin {
        plugin: plugin.to_owned(),
        instance: "one".to_owned(),
        ..StartPlugin::default()
    }
}

fn reason(start: &StartPlugin, running: &[&StartPlugin]) -> String {
    match check_start(start, 2, &given(), running) {
        Ok(()) => String::new(),
        Err(refused) => refused.to_string(),
    }
}

#[test]
fn a_name_that_could_be_a_path_or_a_party_of_the_body_names_no_plugin() {
    for name in ["", "-a", "a/b", "..", "A", "core", "launcher", "host"] {
        assert!(!is_plugin_name(name), "{name}");
    }
    assert!(is_plugin_name("git-hub2"));
    for instance in ["", ".", "..", "a/b", "a.start", "a.sockets"] {
        let mut s = start("a");
        s.instance = instance.to_owned();
        assert!(
            reason(&s, &[]).ends_with("does not name a start"),
            "{instance}"
        );
    }
    assert_eq!(
        check_start(&start("a"), 1, &given(), &[]).map_err(|r| r.0),
        Err("a plugin gets two sockets, and 1 came".to_owned())
    );
}

#[test]
fn a_brain_s_key_is_in_no_box_as_a_secret() {
    let mut brain = start("brain");
    brain.key = "model".to_owned();
    assert_eq!(reason(&brain, &[]), "");

    let mut with_secret = brain.clone();
    with_secret.r#box = Some(holding(vec![secret("token", "0123456789abcdef")]));
    assert!(reason(&with_secret, &[]).starts_with("a brain's box has no secret"));

    let mut other = start("tool");
    other.r#box = Some(holding(vec![secret("model", "0123456789abcdef")]));
    let told = "model is the key of the brain brain, and so not a secret of tool";
    assert_eq!(reason(&other, &[&brain]), told);
    assert_eq!(reason(&brain, &[&other]), told);

    brain.key = "absent".to_owned();
    assert_eq!(
        reason(&brain, &[]),
        "the launcher was not given the key absent"
    );
}

#[test]
fn one_plugin_opens_boxes_and_its_own_box_names_no_folder() {
    let folder = core::Folder::default();
    let mut first = start("first");
    first.command_box = Some(core::Box {
        folders: vec![folder.clone()],
        ..core::Box::default()
    });
    let mut second = first.clone();
    second.plugin = "second".to_owned();
    assert_eq!(
        reason(&second, &[&first]),
        "first may open boxes already, and only one plugin may"
    );
    assert_eq!(reason(&first, &[&first]), "first still runs");

    second.r#box = Some(core::Box {
        folders: vec![folder],
        ..core::Box::default()
    });
    assert!(reason(&second, &[]).ends_with("names no folder of its own"));
}

#[test]
fn a_door_is_only_for_hosts_and_secrets_that_hold_together() {
    let told = |b: &core::Box| match new_door("b", b, &given()) {
        Ok(_) => String::new(),
        Err(refused) => refused.to_string(),
    };
    let good = secret("token", "0123456789abcdef");
    assert_eq!(told(&holding(vec![good.clone()])), "");

    let mut private = holding(Vec::new());
    private.private_hosts = vec!["10.0.0.1:80".to_owned()];
    assert!(told(&private).contains("is not among the hosts"));
    private.hosts = vec!["*.local:80".to_owned()];
    private.private_hosts = private.hosts.clone();
    assert!(told(&private).ends_with("is not named in full"));

    for placeholder in ["short", "0123456789 abcdef", &"x".repeat(257)] {
        let b = holding(vec![secret("token", placeholder)]);
        assert!(told(&b).contains("visible ASCII"), "{placeholder}");
    }
    let inside = holding(vec![good.clone(), secret("model", "0123456789abcdefg")]);
    assert!(told(&inside).ends_with("hold each other"));
    let twice = holding(vec![good.clone(), secret("token", "fedcba9876543210")]);
    assert!(told(&twice).ends_with("is there twice"));

    let mut elsewhere = good.clone();
    elsewhere.hosts = vec!["other.example.com:443".to_owned()];
    assert!(told(&holding(vec![elsewhere])).ends_with("which the box may not reach"));

    let mut nowhere = good;
    nowhere.hosts.clear();
    let door = new_door("b", &holding(vec![nowhere]), &given()).map(|d| d.secrets.len());
    assert_eq!(door, Ok(0));
}
