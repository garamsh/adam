//! Reads a spec from a YAML file and fills in what the machine knows
//! (docs/architecture/body-contract.md, "The spec as a file"). It refuses only what it cannot turn
//! into the message; the core judges the rest.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use adam_contract::body::v1beta1::{KindPackage, Spec};
use prost_reflect::{DynamicMessage, Kind, MessageDescriptor};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{Failure, descriptor, yaml};

/// What the reader of a spec knows better than the person who wrote it.
pub struct Machine {
    /// The person's home folder.
    pub home: PathBuf,
    /// Where the programs that came with Adam are.
    pub libexec: PathBuf,
}

/// The fields of the spec before `uses`, and what to write in their place.
const BEFORE: [(&str, &str); 3] = [
    (
        "routes",
        "write `host: {to: <the brain>}`, and `uses` under a plugin that is to get less than all",
    ),
    (
        "seats",
        "a plugin that has settings of its own is a plugin of its own",
    ),
    (
        "host_connections",
        "the host's devices are not named in a spec",
    ),
];

const ROLES_BEFORE: [&str; 3] = ["brain", "connection", "checker"];

pub fn read(path: &Path, machine: &Machine) -> Result<Spec, Failure> {
    let text = fs::read_to_string(path)
        .map_err(|why| Failure::new(format!("open {}: {why}", path.display())))?;
    let folder = std::path::absolute(path)?;
    let folder = folder.parent().unwrap_or(Path::new("/"));
    let mut tree = yaml::one_document(&text)?;
    refuse_the_spec_before(&tree)?;
    let spec = descriptor("adam.body.v1beta1.Spec")?;
    check_fields(&tree, &spec, "")?;
    let resolve = |path: &str| machine.resolve(folder, path);

    // The two fields of bytes are written as a person writes them, so they are taken out before the
    // tree is read as the message and put into the message after.
    let mut digests = Vec::new();
    for (at, plugin) in items(&mut tree, "plugins").enumerate() {
        let program = plugin.get_mut("program").and_then(Value::as_object_mut);
        digests.push(match program.and_then(|program| program.remove("digest")) {
            None | Some(Value::Null) => None,
            Some(written) => Some(written.as_str().and_then(digest_of).ok_or_else(|| {
                Failure::new(format!(
                    "plugins[{at}].program.digest: want `sha256:` and 64 hexadecimal digits"
                ))
            })?),
        });
    }
    let mut packages = Vec::new();
    for (at, kind) in items(&mut tree, "kinds").enumerate() {
        match kind.as_object_mut().and_then(|kind| kind.remove("package")) {
            None | Some(Value::Null) => packages.push(Vec::new()),
            Some(written) => {
                let path = written.as_str().filter(|path| !path.is_empty());
                let path = path.ok_or_else(|| {
                    Failure::new(format!("kinds[{at}].package: want the path of the package"))
                })?;
                packages.push(
                    fs::read(resolve(path)).map_err(|why| {
                        Failure::new(format!("kinds[{at}].package: {path}: {why}"))
                    })?,
                );
            }
        }
    }

    let dynamic =
        DynamicMessage::deserialize(spec, tree).map_err(|why| Failure::new(why.to_string()))?;
    let mut spec: Spec = dynamic
        .transcode_to()
        .map_err(|why| Failure::new(why.to_string()))?;
    for (kind, package) in spec.kinds.iter_mut().zip(packages) {
        kind.package = package.into();
    }
    for (plugin, digest) in spec.plugins.iter_mut().zip(digests) {
        for boxed in plugin.r#box.iter_mut().chain(&mut plugin.command_box) {
            for folder in &mut boxed.folders {
                folder.source = resolve(&folder.source);
            }
            for socket in &mut boxed.sockets {
                socket.source = resolve(&socket.source);
            }
        }
        let Some(program) = plugin.program.as_mut() else {
            continue;
        };
        if program.path.is_empty() {
            continue;
        }
        program.path = if program.path.contains('/') {
            resolve(&program.path)
        } else {
            text_of(&machine.libexec.join(&program.path))
        };
        program.digest = match digest {
            Some(digest) => digest,
            None => file_digest(Path::new(&program.path)).map_err(|why| {
                Failure::new(format!(
                    "plugin {:?}: take the digest of its program: {why}",
                    plugin.name
                ))
            })?,
        }
        .into();
    }
    add_the_common_kinds(&mut spec);
    Ok(spec)
}

impl Machine {
    /// A path of the file as a path of the machine. An empty one stays empty.
    fn resolve(&self, folder: &Path, path: &str) -> String {
        if path.is_empty() {
            return String::new();
        }
        match path.strip_prefix("~/") {
            Some(below) => text_of(&self.home.join(below)),
            // An absolute path takes the place of the folder.
            None => text_of(&folder.join(path)),
        }
    }
}

/// The path without `.` and without `..` where a name stands before it.
fn text_of(path: &Path) -> String {
    use std::path::Component;
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    clean.to_string_lossy().into_owned()
}

/// The core knows no kind, so the host gives it the common ones.
fn add_the_common_kinds(spec: &mut Spec) {
    for kind in adam_kinds::ALL {
        if !spec.kinds.iter().any(|had| had.package == kind.package) {
            spec.kinds.push(KindPackage {
                package: kind.package.into(),
            });
        }
    }
}

fn refuse_the_spec_before(tree: &Value) -> Result<(), Failure> {
    let refuse = |field: &str, instead: &str| {
        Err(Failure::new(format!(
            "{field} is of the spec of before: {instead}"
        )))
    };
    let Some(spec) = tree.as_object() else {
        return Ok(());
    };
    for (field, instead) in BEFORE {
        if spec.contains_key(field) {
            return refuse(field, instead);
        }
    }
    let plugins = spec.get("plugins").and_then(Value::as_array);
    for (at, plugin) in plugins.into_iter().flatten().enumerate() {
        for role in ROLES_BEFORE {
            if plugin.get(role).is_some() {
                return refuse(
                    &format!("plugins[{at}].{role}"),
                    "write what it holds on the plugin itself, and say what it uses with `uses`",
                );
            }
        }
    }
    Ok(())
}

/// The items of a list of the spec.
fn items<'a>(tree: &'a mut Value, name: &str) -> impl Iterator<Item = &'a mut Value> {
    tree.get_mut(name)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

/// Refuses what protobuf's JSON reader would let pass: a field under its name in that form in place
/// of its name in the `.proto`, and an enum as a number. It also names the field that holds no list
/// or no mapping where one is wanted. Other values are left to that reader.
fn check_fields(value: &Value, message: &MessageDescriptor, at: &str) -> Result<(), Failure> {
    if message.parent_file().package_name() == "google.protobuf" || value.is_null() {
        return Ok(());
    }
    let Some(object) = value.as_object() else {
        let at = if at.is_empty() { "the file" } else { at };
        return Err(Failure::new(format!("{at}: want a mapping")));
    };
    for (name, value) in object {
        let path = match at {
            "" => name.clone(),
            at => format!("{at}.{name}"),
        };
        let Some(field) = message.fields().find(|field| field.name() == name) else {
            return Err(Failure::new(format!("{path}: there is no such field")));
        };
        // A mapping from names holds its values under them.
        let items: Vec<(String, &Value)> = if field.is_map() {
            continue;
        } else if field.is_list() {
            match value {
                Value::Null => Vec::new(),
                Value::Array(list) => list
                    .iter()
                    .enumerate()
                    .map(|(at, item)| (format!("{path}[{at}]"), item))
                    .collect(),
                _ => return Err(Failure::new(format!("{path}: want a list"))),
            }
        } else {
            vec![(path, value)]
        };
        for (path, item) in items {
            match field.kind() {
                Kind::Message(message) => check_fields(item, &message, &path)?,
                Kind::Enum(_) if item.is_number() => {
                    return Err(Failure::new(format!(
                        "{path}: write the name of the value, not its number"
                    )));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn digest_of(written: &str) -> Option<Vec<u8>> {
    let hex = written.strip_prefix("sha256:")?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    hex.chunks(2)
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()
        })
        .collect()
}

fn file_digest(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut piece = vec![0; 64 * 1024];
    loop {
        match file.read(&mut piece)? {
            0 => return Ok(hash.finalize().to_vec()),
            read => hash.update(&piece[..read]),
        }
    }
}

#[cfg(test)]
mod tests {
    use prost::Message as _;

    use super::*;

    const ONE: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000001";

    fn read_of(spec: &str) -> (tempfile::TempDir, Result<Spec, Failure>) {
        let dir = tempfile::tempdir().expect("a folder");
        let write = |path: &str, content: &str| {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
            fs::write(path, content).expect("a file");
        };
        write("spec.yaml", spec);
        write("libexec/adam/adam-sandbox", "sandbox");
        write("arm.binpb", "package");
        let machine = Machine {
            home: dir.path().join("home"),
            libexec: dir.path().join("libexec/adam"),
        };
        let read = read(&dir.path().join("spec.yaml"), &machine);
        (dir, read)
    }

    #[test]
    fn a_spec_is_filled_in_with_what_the_machine_knows() {
        let (dir, spec) = read_of(&format!(
            "name: demo
plugins:
  - name: desk
    program: {{path: adam-sandbox}}
    reach: REACH_IN_BOX
    box:
      folders:
        - {{source: ~/work, target: /work, writable: true}}
        - {{source: ./near, target: /near}}
        - {{source: '', target: /own}}
      hosts: [\"git.example.com:443\"]
    command_box:
      folders: [{{source: ./commands, target: /commands}}]
  - name: llm
    program: {{path: ./brain, digest: {ONE}}}
    settings: {{half: 0.5, big: 0x10, text: \"true\", on: true, none: ~, word: yes}}
    uses: {{shell: desk}}
    key: model
host: {{to: llm}}
kinds:
  - package: arm.binpb
events: {{max_bytes: 18446744073709551615}}
"
        ));
        let spec = spec.expect("a spec");
        let at = |path: &str| text_of(&dir.path().join(path));

        let desk = &spec.plugins[0];
        let program = desk.program.as_ref().expect("a program");
        assert_eq!(program.path, at("libexec/adam/adam-sandbox"));
        assert_eq!(
            program.digest.as_ref(),
            Sha256::digest("sandbox").as_slice()
        );
        let boxed = desk.r#box.as_ref().expect("a box");
        let sources: Vec<&str> = boxed.folders.iter().map(|f| f.source.as_str()).collect();
        assert_eq!(sources, [at("home/work"), at("near"), String::new()]);
        let commands = desk.command_box.as_ref().expect("a box for commands");
        assert_eq!(commands.folders[0].source, at("commands"));

        let brain = &spec.plugins[1];
        let program = brain.program.as_ref().expect("a program");
        assert_eq!(program.path, at("brain"));
        assert_eq!(program.digest.len(), 32);
        assert_eq!(program.digest.last(), Some(&1));
        assert_eq!(brain.uses.get("shell").map(String::as_str), Some("desk"));

        let settings = serde_json::to_value(
            DynamicMessage::decode(
                descriptor("google.protobuf.Struct").expect("Struct"),
                brain
                    .settings
                    .as_ref()
                    .expect("settings")
                    .encode_to_vec()
                    .as_slice(),
            )
            .expect("settings"),
        )
        .expect("JSON");
        assert_eq!(
            settings,
            serde_json::json!({"half": 0.5, "big": 16.0, "text": "true", "on": true,
                "none": null, "word": "yes"})
        );
        assert_eq!(spec.events.expect("limits").max_bytes, u64::MAX);
        assert_eq!(spec.kinds[0].package.as_ref(), b"package");
        assert_eq!(spec.kinds.len(), 1 + adam_kinds::ALL.len());
    }

    #[test]
    fn what_cannot_become_the_message_is_refused() {
        let cases = [
            ("", "the file is empty"),
            ("# nothing\n", "the file is empty"),
            (
                "name: demo\n---\nname: demo\n",
                "more than one YAML document",
            ),
            ("name: demo\nplugin: []\n", "plugin: there is no such field"),
            (
                "name: demo\ninternetLimited: true\n",
                "internetLimited: there is no such field",
            ),
            (
                "plugins: [{box: {folder: []}}]\n",
                "plugins[0].box.folder: there is no such field",
            ),
            ("name: demo\nname: demo\n", "\"name\" is there twice"),
            (
                "plugins: [{settings: {a: 1, a: 2}}]\n",
                "\"a\" is there twice",
            ),
            ("name: &n demo\n", "anchors are not read"),
            ("name: demo\nplugins: [*p]\n", "unknown anchor"),
            ("plugins: [{settings: {a: .inf}}]\n", "infinity"),
            ("name: !!str demo\n", "tags are not read"),
            ("plugins: [{reach: 1}]\n", "not its number"),
            ("plugins: [{reach: NEAR}]\n", "NEAR"),
            ("plugins: llm\n", "plugins: want a list"),
            ("plugins: [llm]\n", "plugins[0]: want a mapping"),
            (
                "plugins: [{program: {path: x, digest: abc}}]\n",
                "want `sha256:`",
            ),
            (
                "plugins: [{name: llm, program: {path: gone}}]\n",
                "plugin \"llm\"",
            ),
            (
                "routes: [{connection: host, brain: llm}]\n",
                "routes is of the spec of before: write `host:",
            ),
            (
                "plugins: [{brain: {}}]\n",
                "plugins[0].brain is of the spec of before",
            ),
        ];
        for (spec, want) in cases {
            let (_dir, read) = read_of(spec);
            let why = read.expect_err(spec).to_string();
            assert!(why.contains(want), "{spec:?}: {why}");
        }
    }
}
