//! What no box is given, on folders that the tests make.
#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use adam_box::{Program, Wall, WallError};

const PROGRAM: &str = "/work-3/bin/plugin";

const GOOD_TARGETS: [&[&str]; 5] = [
    &["/work"],
    &["/work", "/work-2"],
    &["/tmp/x"],
    &["/home/other"],
    &["/work-3/other"],
];

/// The folder of the bodies is `/data/bodies`, by the name `/link/bodies` too.
const BAD_TARGETS: [&[&str]; 30] = [
    &[""],
    &["work"],
    &["/work/"],
    &["/work/../etc"],
    &["/"],
    &["/etc"],
    &["/etc/x"],
    &["/usr/lib"],
    &["/bin"],
    &["/sbin"],
    &["/lib"],
    &["/lib64"],
    &["/dev"],
    &["/sys"],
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

fn program(of: &str, name: &Path) -> Program {
    Program {
        of: of.to_owned(),
        names: vec![name.to_owned()],
    }
}
