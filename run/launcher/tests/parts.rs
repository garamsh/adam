//! What the box of a plugin and that of a command hold.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use adam_box::{Content, Program, Wall};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2::StartPlugin;
use adam_contract::start::v1alpha1::{Endpoint, Start};
use adam_launcher::{Layout, Mounts, Parts, Programs, key_pipe, start_information};
use adam_sluice::Opening;
use prost::Message as _;
use sha2::{Digest as _, Sha256};

struct Body {
    folder: tempfile::TempDir,
    layout: Layout,
    wall: Wall,
    programs: Programs,
}

impl Body {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let body = folder.path().join("bodies/b");
        let layout = Layout::of(&body);
        for made in [
            layout.home(),
            layout.outputs(),
            layout.door(),
            layout.programs(),
        ] {
            fs::create_dir_all(made).expect("made");
        }
        let wall = Wall::new(&body).expect("the wall");
        let programs = Programs::at(layout.programs());
        Self {
            folder,
            layout,
            wall,
            programs,
        }
    }

    fn outside<'a>(&'a self, outside: Result<&'a [Program], &'a str>) -> Parts<'a> {
        Parts {
            layout: &self.layout,
            wall: &self.wall,
            programs: &self.programs,
            outside,
            user: 7,
            group: 8,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.folder.path().join(name);
        fs::create_dir_all(&path).expect("made");
        path.canonicalize().expect("its path")
    }
}

fn folder(source: &Path, target: &str, writable: bool) -> core::Folder {
    core::Folder {
        source: source.to_str().expect("a path").to_owned(),
        target: target.to_owned(),
        writable,
    }
}

fn program(body: &Body) -> core::Program {
    let path = body.folder("bin").join("program");
    fs::write(&path, b"the program").expect("written");
    core::Program {
        path: path.to_str().expect("a path").to_owned(),
        digest: Sha256::digest(b"the program").to_vec().into(),
        arguments: Vec::new(),
    }
}

fn targets(mounts: &Mounts) -> Vec<String> {
    let machine = 4;
    mounts
        .list()
        .iter()
        .skip(machine)
        .map(|m| {
            let writable = matches!(m.content, Content::Open { writable: true, .. });
            format!("{}{}", m.target, if writable { " rw" } else { "" })
        })
        .collect()
}

#[test]
fn a_plugin_s_box_holds_what_its_start_names_and_its_program_last() {
    let body = Body::new();
    let work = body.folder("work");
    let door = body.folder("gateway");
    let socket = body.folder("s").join("desk.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("listening");
    let program = program(&body);
    let start = StartPlugin {
        program: Some(program.clone()),
        r#box: Some(core::Box {
            sockets: vec![core::LocalSocket {
                name: "desk".to_owned(),
                source: socket.to_str().expect("a path").to_owned(),
            }],
            ..core::Box::default()
        }),
        command_box: Some(core::Box {
            folders: vec![folder(&work, "/work", true)],
            ..core::Box::default()
        }),
        ..StartPlugin::default()
    };
    let opening = Opening {
        folder: door,
        socket: "gateway.sock",
        ca: b"a CA".to_vec(),
    };
    let (mounts, sockets) = body
        .outside(Ok(&[]))
        .plugin(&start, Some(&opening))
        .expect("put together");
    assert_eq!(
        targets(&mounts),
        [
            "/run/adam/gateway",
            "/run/adam/ca.pem",
            "/run/adam/sockets/desk",
            "/work rw",
            "/home/agent rw",
            "/run/adam/outputs",
            "/run/adam/boxes",
            program.path.as_str(),
        ]
    );
    assert_eq!(sockets.len(), 1);
    // What the spec names on the machine, and nothing that the launcher made.
    assert_eq!(mounts.sources().len(), 2);

    let command = body
        .outside(Ok(&[]))
        .command(start.command_box.as_ref().expect("rules"), None)
        .expect("put together");
    assert_eq!(
        targets(&command),
        ["/work rw", "/home/agent rw", "/run/adam/outputs"]
    );
}

#[test]
fn nothing_of_the_machine_is_writable_while_a_program_outside_is_not_known() {
    let body = Body::new();
    let work = body.folder("work");
    let parts = body.outside(Err("the core has not said"));
    let rules = |writable| core::Box {
        folders: vec![folder(&work, "/work", writable)],
        ..core::Box::default()
    };
    let refused = parts.command(&rules(true), None).err().expect("refused");
    assert_eq!(
        refused.to_string(),
        "no box gets a folder to write in: the core has not said"
    );
    assert!(parts.command(&rules(false), None).is_ok());

    let program = [Program {
        of: "the core".to_owned(),
        names: vec![work.join("core")],
    }];
    let parts = body.outside(Ok(&program));
    assert!(parts.command(&rules(true), None).is_err());
    assert!(parts.command(&rules(false), None).is_ok());
}

#[test]
fn a_socket_cannot_take_the_name_of_one_the_launcher_makes() {
    let body = Body::new();
    let program = program(&body);
    for name in ["gateway", "boxes", "../x", ""] {
        let start = StartPlugin {
            program: Some(program.clone()),
            r#box: Some(core::Box {
                sockets: vec![core::LocalSocket {
                    name: name.to_owned(),
                    source: "/nowhere".to_owned(),
                }],
                ..core::Box::default()
            }),
            ..StartPlugin::default()
        };
        let refused = body.outside(Ok(&[])).plugin(&start, None).err();
        let refused = refused.expect("refused").to_string();
        assert!(
            refused.ends_with("does not name a socket of its own"),
            "{refused}"
        );
    }
}

#[test]
fn a_plugin_is_told_the_endpoints_that_the_launcher_made_and_no_others() {
    let start = StartPlugin {
        start: Some(Start {
            name: "p".to_owned(),
            endpoints: vec![Endpoint {
                name: "gateway".to_owned(),
                path: "/tmp/elsewhere".to_owned(),
            }],
            ..Start::default()
        }),
        r#box: Some(core::Box {
            sockets: vec![core::LocalSocket {
                name: "desk".to_owned(),
                source: "/somewhere".to_owned(),
            }],
            ..core::Box::default()
        }),
        command_box: Some(core::Box::default()),
        ..StartPlugin::default()
    };
    let mut content = Vec::new();
    File::from(start_information(&start, None).expect("made"))
        .read_to_end(&mut content)
        .expect("read");
    let told = Start::decode(content.as_slice()).expect("a Start");
    let endpoints: Vec<_> = told.endpoints.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(told.name, "p");
    assert_eq!(
        endpoints,
        ["/run/adam/sockets/desk", "/run/adam/boxes/boxes.sock"]
    );
}

#[test]
fn a_key_is_read_once_and_a_plugin_without_one_reads_nothing() {
    for key in [&b"the key"[..], b""] {
        let mut pipe = key_pipe(key).expect("made");
        let mut read = Vec::new();
        pipe.read_to_end(&mut read).expect("read");
        assert_eq!(read, key);
    }
}
