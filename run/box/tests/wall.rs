//! What no box is given, on folders that the tests make. One test holds the wall against that of the
//! Go package `internal/launcher`, on the same folders.
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use adam_box::{Content, Program, Wall, WallError, machine_files};
use serde_json::{Value, json};

const PROGRAM: &str = "/work-3/bin/plugin";

const GOOD_TARGETS: [&[&str]; 5] = [
    &["/work"],
    &["/work", "/work-2"],
    &["/tmp/x"],
    &["/home/other"],
    &["/work-3/other"],
];

/// The folder of the bodies is `/data/bodies`, by the name `/link/bodies` too.
const BAD_TARGETS: [&[&str]; 24] = [
    &[""],
    &["work"],
    &["/work/"],
    &["/work/../etc"],
    &["/"],
    &["/etc"],
    &["/etc/x"],
    &["/usr/lib"],
    &["/proc"],
    &["/run"],
    &["/run/adam"],
    &["/run/adam/boxes"],
    &["/tmp"],
    &["/home"],
    &["/home/agent"],
    &["/home/agent/x"],
    &["/work", "/work"],
    &["/work", "/work/in"],
    &["/work/in", "/work"],
    &["/work-3"],
    &["/work-3/bin/plugin"],
    &["/data"],
    &["/data/bodies/one"],
    &["/link"],
];

/// Folders and sockets around the folder of the bodies, with links to them.
struct Bodies {
    /// Short, since sockets are in it.
    temporary: tempfile::TempDir,
    _sockets: [UnixListener; 2],
}

impl Bodies {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("a folder");
        let top = temporary.path();
        for folder in [
            "above/bodies/one/launcher",
            "above/bodies/two",
            "above/beside",
        ] {
            fs::create_dir_all(top.join(folder)).expect("a folder");
        }
        for (name, to) in [
            ("to-body", "above/bodies/one"),
            ("to-bodies", "above/bodies"),
            ("to-above", "above"),
            ("to-beside", "above/beside"),
        ] {
            symlink(top.join(to), top.join(name)).expect("a link");
        }
        symlink("to-body", top.join("to-link")).expect("a link");
        // A link in a body's folder that leads out of it.
        symlink(top.join("above/beside"), top.join("above/bodies/one/out")).expect("a link");
        let sockets = ["above/bodies/one/core.sock", "above/beside/own.sock"]
            .map(|path| UnixListener::bind(top.join(path)).expect("a socket"));
        Self {
            temporary,
            _sockets: sockets,
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.temporary.path().join(path)
    }

    /// The path that the launcher is given has a link in it too.
    fn body(&self) -> PathBuf {
        self.at("to-bodies/one")
    }

    /// Sources that reach the folder of the bodies.
    fn reaching(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = [
            "",
            "above",
            "above/bodies",
            "above/bodies/one",
            "above/bodies/two",
            "above/bodies/one/launcher",
            "to-body",
            "to-bodies",
            "to-above",
            "to-link",
            "to-bodies/one/launcher",
            "above/beside/../bodies",
        ]
        .map(|path| self.at(path))
        .to_vec();
        paths.push(PathBuf::from("/"));
        paths
    }
}

#[test]
fn the_folder_of_the_bodies_stays_out() {
    let bodies = Bodies::new();
    let wall = Wall::new(&bodies.body()).expect("a wall");
    let refused =
        |path: &Path, socket| matches!(wall.open(path, socket), Err(WallError::Bodies(_)));
    for path in bodies.reaching() {
        assert!(refused(&path, false), "{}", path.display());
    }
    assert!(refused(&bodies.at("above/bodies/one/core.sock"), true));
    assert!(refused(&bodies.at("to-body/core.sock"), true));
    let through = wall.open(&bodies.at("above/bodies/one/out"), false);
    assert!(
        matches!(through, Err(WallError::Link { .. })),
        "{through:?}"
    );

    for (path, socket) in [
        ("above/beside", false),
        ("to-beside", false),
        ("above/beside/own.sock", true),
    ] {
        let opened = wall.open(&bodies.at(path), socket);
        assert!(opened.is_ok(), "the control: {path}: {opened:?}");
    }
    let as_folder = wall.open(&bodies.at("above/beside/own.sock"), false);
    assert!(matches!(
        as_folder,
        Err(WallError::Kind {
            kind: "a folder",
            ..
        })
    ));
    let as_socket = wall.open(&bodies.at("above/beside"), true);
    assert!(matches!(
        as_socket,
        Err(WallError::Kind {
            kind: "a socket",
            ..
        })
    ));
    let relative = wall.open(Path::new("above/beside"), false);
    assert!(matches!(relative, Err(WallError::Relative(_))));
}

/// The folder may be mounted at a second path, which no link tells. The test makes that in a namespace
/// of its own, in which it runs itself again.
#[test]
fn the_folder_is_seen_behind_a_mount() {
    const INSIDE: &str = "ADAM_TEST_MOUNTS";
    if let Some(top) = std::env::var_os(INSIDE) {
        let top = PathBuf::from(top);
        let wall = Wall::new(&top.join("bodies/one")).expect("a wall");
        for path in ["second", "holder", "of-one"] {
            let opened = wall.open(&top.join(path), false);
            assert!(
                matches!(opened, Err(WallError::Bodies(_))),
                "{path}: {opened:?}"
            );
        }
        let opened = wall.open(&top.join("of-other"), false);
        assert!(
            opened.is_ok(),
            "the control: another folder mounted twice: {opened:?}"
        );
        return;
    }
    let temporary = tempfile::tempdir().expect("a folder");
    let top = fs::canonicalize(temporary.path()).expect("its path");
    for folder in [
        "bodies/one",
        "second",
        "holder/deep",
        "of-one",
        "other",
        "of-other",
    ] {
        fs::create_dir_all(top.join(folder)).expect("a folder");
    }
    let script = r#"mount --bind "$1/bodies" "$1/second"; mount --bind "$1/bodies" "$1/holder/deep"; mount --bind "$1/bodies/one" "$1/of-one"
mount --bind "$1/other" "$1/of-other"; exec "$2" --exact the_folder_is_seen_behind_a_mount --nocapture"#;
    let ran = Command::new("unshare")
        .args(["-Urm", "sh", "-ec", script, "sh"])
        .arg(&top)
        .arg(std::env::current_exe().expect("this program"))
        .env(INSIDE, &top)
        .output()
        .expect("unshare");
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(
        ran.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

#[test]
fn no_box_writes_where_it_says_what_a_program_outside_is() {
    let temporary = tempfile::tempdir().expect("a folder");
    let top = fs::canonicalize(temporary.path()).expect("its path");
    for folder in ["bodies/one", "code/bin", "code/other"] {
        fs::create_dir_all(top.join(folder)).expect("a folder");
    }
    let wall = Wall::new(&top.join("bodies/one")).expect("a wall");
    let place = top.join("code/bin/adam-launcher");
    let programs = [
        program("another", Path::new("/usr/bin/env")),
        program("the launcher", &place),
    ];
    // Also while an update has it moved away.
    for _ in 0..2 {
        for (path, writable) in [("code", false), ("code/bin", false), ("code/other", true)] {
            let folder = top.join(path);
            assert!(
                wall.open_folder(&folder, false, &programs).is_ok(),
                "{path}"
            );
            let opened = wall.open_folder(&folder, true, &programs);
            assert_eq!(opened.is_ok(), writable, "{path}: {opened:?}");
        }
        fs::write(&place, "").expect("the program");
    }
}

#[test]
fn a_folder_goes_only_where_a_box_has_nothing_else() {
    let temporary = tempfile::tempdir().expect("a folder");
    let top = fs::canonicalize(temporary.path()).expect("its path");
    fs::create_dir_all(top.join("data/bodies")).expect("a folder");
    symlink("data", top.join("link")).expect("a link");
    // The targets are paths in a box, so those of the bodies are the ones of this machine.
    let wall = Wall::new(&top.join("link/bodies/one")).expect("a wall");
    let on_top = |path: &str| format!("{}{path}", top.display());
    for good in GOOD_TARGETS {
        assert!(wall.check_targets(good, Some(PROGRAM)).is_ok(), "{good:?}");
    }
    for bad in BAD_TARGETS {
        let moved: Vec<String> = bad
            .iter()
            .map(|&path| match path {
                "/data" | "/data/bodies/one" | "/link" => on_top(path),
                other => other.to_owned(),
            })
            .collect();
        let moved: Vec<&str> = moved.iter().map(String::as_str).collect();
        assert!(
            wall.check_targets(&moved, Some(PROGRAM)).is_err(),
            "{moved:?}"
        );
    }
    assert!(wall.check_targets(&["/work\0"], None).is_err());
}

#[test]
fn the_wall_decides_what_the_go_one_does() {
    let bodies = Bodies::new();
    let top = fs::canonicalize(bodies.temporary.path()).expect("its path");
    fs::create_dir_all(top.join("code/bin")).expect("a folder");
    fs::create_dir_all(top.join("code/other")).expect("a folder");
    let body = bodies.body();
    let wall = Wall::new(&body).expect("a wall");

    let mut targets: Vec<Vec<String>> = GOOD_TARGETS
        .iter()
        .chain(&BAD_TARGETS)
        .map(|case| case.iter().map(|&path| path.to_owned()).collect())
        .collect();
    // Each place that a box has for something else, and what is in it.
    for place in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/etc",
        "/proc",
        "/dev",
        "/sys",
        "/run/adam",
        "/tmp",
        "/home/agent",
    ] {
        targets.push(vec![place.to_owned()]);
        targets.push(vec![format!("{place}/in")]);
    }
    for path in ["above/bodies/one", "to-bodies", "above/beside"] {
        targets.push(vec![format!("{}/{path}", top.display())]);
    }
    let mut opens: Vec<(PathBuf, bool)> = bodies
        .reaching()
        .into_iter()
        .map(|path| (path, false))
        .collect();
    for (path, socket) in [
        ("above/beside", false),
        ("to-beside", false),
        ("above/beside", true),
        ("above/beside/own.sock", true),
        ("above/beside/own.sock", false),
        ("above/bodies/one/core.sock", true),
        ("to-body/core.sock", true),
        ("above/bodies/one/out", false),
        ("nowhere", false),
    ] {
        opens.push((bodies.at(path), socket));
    }
    opens.push((PathBuf::from("relative"), false));
    let programs = [
        program("another", Path::new("/usr/bin/env")),
        program("the launcher", &top.join("code/bin/adam-launcher")),
        program("the core", &top.join("code/bin/core")),
    ];
    let folders: Vec<(PathBuf, bool)> = ["code", "code/bin", "code/other", "above/beside"]
        .iter()
        .flat_map(|path| [(top.join(path), false), (top.join(path), true)])
        .collect();

    let described = |cases: &[(PathBuf, bool)]| -> Vec<Value> {
        cases
            .iter()
            .map(|(path, flag)| json!({"path": path, "flag": flag}))
            .collect()
    };
    let cases = json!({
        "body": body,
        "program": PROGRAM,
        "targets": targets,
        "opens": described(&opens),
        "folders": described(&folders),
        "programs": programs,
    });
    let asked = top.join("cases.json");
    fs::write(&asked, cases.to_string()).expect("the cases");
    let ran = Command::new("go")
        .args([
            "test",
            "-run",
            "^TestWallsForRust$",
            "-count=1",
            "./internal/launcher",
        ])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .env("ADAM_WALL_COMPARE", &asked)
        .output()
        .expect("go");
    assert!(
        ran.status.success(),
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    let answer = fs::read(top.join("cases.json.out")).expect("what the Go wall decided");
    let theirs: Value = serde_json::from_slice(&answer).expect("its answer");

    let targets: Vec<String> = targets
        .iter()
        .map(|case| {
            let case: Vec<&str> = case.iter().map(String::as_str).collect();
            verdict(wall.check_targets(&case, Some(PROGRAM)))
        })
        .collect();
    let opens: Vec<String> = opens
        .iter()
        .map(|(path, socket)| verdict(wall.open(path, *socket)))
        .collect();
    let folders: Vec<String> = folders
        .iter()
        .map(|(path, writable)| verdict(wall.open_folder(path, *writable, &programs)))
        .collect();
    let user = rustix::process::getuid().as_raw();
    let group = rustix::process::getgid().as_raw();
    let machine: BTreeMap<String, String> = machine_files(user, group)
        .into_iter()
        .map(|mount| match mount.content {
            Content::Data(data) => (mount.target, String::from_utf8_lossy(&data).into_owned()),
            other => panic!("not a file of text: {other:?}"),
        })
        .collect();
    let ours = json!({"targets": targets, "opens": opens, "folders": folders, "machine": machine});
    assert_eq!(ours, theirs);
}

fn program(of: &str, name: &Path) -> Program {
    Program {
        of: of.to_owned(),
        names: vec![name.to_owned()],
    }
}

fn verdict<T>(decided: Result<T, WallError>) -> String {
    match decided {
        Ok(_) => "ok".to_owned(),
        Err(WallError::Io { .. }) => "cannot".to_owned(),
        Err(refused) => refused.to_string(),
    }
}
