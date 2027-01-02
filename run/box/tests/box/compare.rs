//! Holds the boxes of this crate against those of the Go package `internal/launcher/box`, which
//! makes them from the same descriptions on the same machine.
//!
//! Two comparisons: what bubblewrap is told and handed, taken by a program that stands in its
//! place, and what a program finds in the box that bubblewrap then makes.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::num::NonZeroU64;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use adam_box::{Content, Mount, Output, Record, Spec, Tools};
use serde_json::{Value, json};

use crate::{PATIENCE, folder, launch, maker_with, temporary, words};

/// What is put at a path of a box.
enum What {
    Folder { writable: bool },
    Data(&'static str),
    Link(&'static str),
}

/// A box, described for both.
struct Described {
    mounts: Vec<(&'static str, What)>,
    command: Vec<String>,
    environment: Vec<String>,
    directory: &'static str,
    /// Of each descriptor from 0 on, whether it is the file of the output rather than `/dev/null`.
    inherit: Vec<bool>,
    output: Option<u64>,
    gateway: &'static str,
    held: bool,
    max_memory: u64,
    cpu_weight: u32,
}

/// What both have: the folders and the files that the boxes are given.
struct Given {
    folder: PathBuf,
    held: PathBuf,
}

/// Where one of the two makes its box.
struct Side {
    record: PathBuf,
    output: PathBuf,
}

impl Side {
    fn new(at: &Path, name: &str) -> Self {
        let output = at.join(format!("{name}-output"));
        File::create(&output).expect("the output");
        Self {
            record: at.join(format!("{name}.1")),
            output,
        }
    }
}

/// The few options of a box that every box has.
fn plain(command: Vec<String>) -> Described {
    Described {
        mounts: Vec::new(),
        command,
        environment: words(&["PATH=/usr/bin:/bin", "NAME=a value", "EMPTY="]),
        directory: "/tmp",
        inherit: vec![false],
        output: Some(1 << 20),
        gateway: "",
        held: false,
        max_memory: 0,
        cpu_weight: 0,
    }
}

/// All that a box can have, with the descriptors of a plugin.
fn full(command: Vec<String>) -> Described {
    Described {
        mounts: vec![
            ("/work", What::Folder { writable: true }),
            ("/look", What::Folder { writable: false }),
            ("/run/adam/data", What::Data("some data\n")),
            ("/opt/link", What::Link("/work")),
        ],
        directory: "/work",
        inherit: vec![false, true, true, false, false],
        output: None,
        gateway: "/look/socket",
        held: true,
        max_memory: 256 << 20,
        cpu_weight: 321,
        ..plain(command)
    }
}

fn start_here(described: &Described, given: &Given, side: &Side, tools: Tools) {
    let mounted = folder(&given.folder);
    let mounts = described
        .mounts
        .iter()
        .map(|(target, what)| Mount {
            target: (*target).to_owned(),
            content: match what {
                What::Folder { writable } => Content::Open {
                    file: mounted.as_fd(),
                    writable: *writable,
                },
                What::Data(data) => Content::Data(data.as_bytes().to_vec()),
                What::Link(link) => Content::Link((*link).to_owned()),
            },
        })
        .collect();
    let open = |path: &Path| {
        OpenOptions::new()
            .read(true)
            .append(true)
            .open(path)
            .expect("open")
    };
    let null = open(Path::new("/dev/null"));
    let output = open(&side.output);
    let held = open(&given.held);
    let spec = Spec {
        mounts,
        command: described.command.clone(),
        environment: described.environment.clone(),
        directory: described.directory.to_owned(),
        start_within: None,
        inherit: described
            .inherit
            .iter()
            .map(|&out| if out { output.as_fd() } else { null.as_fd() })
            .collect(),
        output: described.output.map(|most| Output {
            file: output.as_fd(),
            most,
        }),
        gateway: (!described.gateway.is_empty()).then(|| described.gateway.to_owned()),
        held: described.held.then(|| held.as_fd()).into_iter().collect(),
        max_memory: NonZeroU64::new(described.max_memory),
        cpu_weight: (described.cpu_weight != 0).then_some(described.cpu_weight),
    };
    let record = Record::make(&side.record).expect("a record");
    let (_changed, ended) = launch(&maker_with(tools), &record, &spec);
    ended.recv_timeout(PATIENCE).expect("the box ends");
}

fn start_in_go(described: &Described, given: &Given, side: &Side, tools: &Tools) {
    let text = |path: &Path| path.to_str().expect("a path in UTF-8").to_owned();
    let mounts: Vec<Value> = described
        .mounts
        .iter()
        .map(|(target, what)| match what {
            What::Folder { writable } => {
                json!({"target": target, "open": text(&given.folder), "writable": writable})
            }
            What::Data(data) => json!({"target": target, "data": data}),
            What::Link(link) => json!({"target": target, "link": link}),
        })
        .collect();
    let path = |tool: &Option<PathBuf>| tool.as_deref().map(text).unwrap_or_default();
    let inherit: Vec<String> = described
        .inherit
        .iter()
        .map(|&out| {
            if out {
                text(&side.output)
            } else {
                "/dev/null".to_owned()
            }
        })
        .collect();
    let bubblewrap = tools
        .bubblewrap
        .clone()
        .or_else(|| std::env::var_os("ADAM_BWRAP").map(PathBuf::from));
    let spec = json!({
        "record": text(&side.record),
        "bubblewrap": path(&bubblewrap),
        "systemd_run": path(&tools.systemd_run),
        "mounts": mounts,
        "command": described.command,
        "environment": described.environment,
        "directory": described.directory,
        "inherit": inherit,
        "output": described.output.map(|_| text(&side.output)).unwrap_or_default(),
        "max_output": described.output.unwrap_or_default(),
        "gateway": described.gateway,
        "held": described.held.then(|| text(&given.held)).into_iter().collect::<Vec<_>>(),
        "max_memory": described.max_memory,
        "cpu_weight": described.cpu_weight,
        "path": std::env::var("PATH").expect("a PATH"),
    });
    let file = side.record.with_extension("json");
    std::fs::write(&file, spec.to_string()).expect("write the description");
    let ran = Command::new("go")
        .args(["test", "-count=1", "-run", "^TestStartForRust$"])
        .arg("./internal/launcher/box")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .env("ADAM_BOX_COMPARE", &file)
        .output()
        .expect("the comparison needs Go");
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stdout)
    );
}

/// What a program standing in the place of a tool writes about the first start of a box.
const STAND_IN: &str = r#"
first() {
    [ -e "$dump/descriptors" ] && return
    ls -l "/proc/$$/fd" >"$dump/descriptors"
    tr '\0' '\n' <"/proc/$$/environ" >"$dump/environment"
    while read -r name value; do
        case $name in SigBlk:|SigIgn:) echo "$name $value" ;; esac
    done <"/proc/$$/status" >"$dump/signals"
    read -r pid _ _ _ _ session _ <"/proc/$$/stat"
    [ "$pid" = "$session" ] && echo own >"$dump/session"
}
"#;

const STAND_IN_BUBBLEWRAP: &str = r#"
case "$*" in
--help) echo "--ro-bind-fd --disable-userns --seccomp --size" ;;
*--unshare-user*) printf '%s\n' "$@" >"$dump/trial" ;;
--args*)
    first
    printf '%s\n' "$@" >"$dump/argv"
    tr '\0' '\n' <"/proc/$$/fd/$2" >"$dump/options"
    cat "/proc/$$/fd/3" >"$dump/order"
    option=
    while read -r word; do
        case $option in
        --seccomp) od -An -v -tx1 "/proc/$$/fd/$word" >"$dump/filter" ;;
        --ro-bind-data) cat "/proc/$$/fd/$word" >>"$dump/data" ;;
        esac
        option=$word
    done <"$dump/options"
    ;;
esac
"#;

const STAND_IN_SYSTEMD_RUN: &str = r#"
case "$*" in
*" --args "*) first; printf '%s\n' "$@" >"$dump/scope" ;;
esac
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
"#;

/// Stand-ins for the tools, which write what they get into `dump`.
fn stand_ins(dump: &Path, scopes: bool) -> Tools {
    std::fs::create_dir(dump).expect("a folder");
    let program = |name: &str, body: &str| {
        let path = dump.join(name);
        let text = format!("#!/bin/sh\ndump='{}'\n{STAND_IN}{body}", dump.display());
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .expect("write a stand-in");
        path
    };
    Tools {
        bubblewrap: Some(program("bwrap", STAND_IN_BUBBLEWRAP)),
        systemd_run: Some(if scopes {
            program("systemd-run", STAND_IN_SYSTEMD_RUN)
        } else {
            "/usr/bin/false".into()
        }),
        ..Tools::default()
    }
}

/// What the order says, without the ways in which the two write the same.
fn order(content: &str) -> String {
    let mut order: BTreeMap<String, Value> = serde_json::from_str(content).expect("an order");
    // Go says apart whether there is an output.
    if order.remove("output") == Some(Value::Bool(false)) {
        order.insert("max_output".to_owned(), Value::Null);
    }
    for (name, none) in [("start_by", json!(0)), ("gateway", json!(""))] {
        if order.get(name) == Some(&none) {
            order.insert(name.to_owned(), Value::Null);
        }
    }
    format!("{order:?}")
}

/// What the stand-ins wrote, by the name of each thing.
fn taken(dump: &Path, side: &Side) -> BTreeMap<&'static str, String> {
    let dumped = |name: &str| std::fs::read_to_string(dump.join(name)).unwrap_or_default();
    let same = |text: String| {
        text.replace(dump.to_str().expect("a path"), "<tools>")
            .replace(side.record.to_str().expect("a path"), "<record>")
            .replace(side.output.to_str().expect("a path"), "<output>")
    };
    let descriptors: BTreeMap<u32, String> = dumped("descriptors")
        .lines()
        .filter_map(|line| {
            let (before, to) = line.split_once(" -> ")?;
            let number: u32 = before.split_whitespace().last()?.parse().ok()?;
            // The shell's own hold on the stand-in that it runs.
            if number >= 10 && to.starts_with(dump.to_str()?) {
                return None;
            }
            // The program that is the supervisor, which is one of the two.
            let to = if to.ends_with("/box.test") || to.contains("/out/box-") {
                "<supervisor>".to_owned()
            } else if to.starts_with("pipe:") {
                "pipe".to_owned()
            } else {
                same(to.to_owned())
            };
            Some((number, to))
        })
        .collect();
    let mut environment: Vec<String> = dumped("environment").lines().map(str::to_owned).collect();
    environment.sort();
    BTreeMap::from([
        ("trial of the walls", same(dumped("trial"))),
        ("scope", same(dumped("scope"))),
        ("arguments", same(dumped("argv"))),
        ("options", same(dumped("options"))),
        ("seccomp filter", dumped("filter")),
        ("data", dumped("data")),
        ("descriptors", format!("{descriptors:#?}")),
        ("environment", environment.join("\n")),
        ("blocked and ignored signals", dumped("signals")),
        ("session", dumped("session")),
        ("order", order(&dumped("order"))),
    ])
}

pub(crate) fn bubblewrap_is_told_and_handed_what_the_go_one_is() {
    for (name, described, scopes) in [
        ("plain", plain(words(&["true"])), false),
        ("full", full(words(&["sh", "-c", "exit 0"])), true),
    ] {
        let at = temporary();
        let given = Given {
            folder: at.path().join("given"),
            held: at.path().join("held"),
        };
        std::fs::create_dir(&given.folder).expect("a folder");
        File::create(&given.held).expect("a file");
        let (here, go) = (Side::new(at.path(), "rust"), Side::new(at.path(), "go"));
        let (ours, theirs) = (at.path().join("rust-tools"), at.path().join("go-tools"));
        start_here(&described, &given, &here, stand_ins(&ours, scopes));
        start_in_go(&described, &given, &go, &stand_ins(&theirs, scopes));
        let (ours, theirs) = (taken(&ours, &here), taken(&theirs, &go));
        assert!(!ours["options"].is_empty() && !ours["seccomp filter"].is_empty());
        assert_eq!(ours["scope"].is_empty(), !scopes);
        // Each was taken: two empty things would be equal too.
        for (thing, value) in &ours {
            let may_be_empty = matches!(*thing, "scope" | "data");
            assert!(may_be_empty || !value.is_empty(), "{name}: {thing}");
        }
        for (thing, value) in &ours {
            assert_eq!(value, &theirs[thing], "{name}: {thing}");
        }
    }
}

/// What a program looks at in its box.
const LOOK: &str = r#"
echo '## environment'; env | sort
echo '## folder'; pwd; umask; cat /proc/sys/kernel/hostname
echo '## own'; grep -E '^(Uid|Gid|Groups|Umask|Cap|NoNewPrivs|Seccomp|Sig(Blk|Ign|Cgt))' /proc/self/status
echo '## first process'; grep -E '^(Uid|Gid|Groups|Umask|Cap|NoNewPrivs|Seccomp)' /proc/1/status
echo '## limits'; cat /proc/self/limits
echo '## score'; cat /proc/self/oom_score_adj
echo '## control group'; cat /proc/self/cgroup
echo '## mounts'
awk '{ for (i = 7; $i != "-"; i++); root = $4; sub(/bindfile[A-Za-z0-9]+/, "bindfile", root) }
    # The supervisor of each is its own program, on whatever disk that was built.
    $5 == "/run/adam/supervisor" { split($6, o, ","); print $5, o[1], o[2], o[3]; next }
    { print $5, root, $6, $(i+1), $(i+3) }' /proc/self/mountinfo
echo '## files'
ls -ld /* /dev/* /etc/* /run/* /run/adam/* /tmp /dev/shm | awk '{ $2 = $5 = $6 = $7 = $8 = ""; if ($NF ~ /supervisor$/) $5 = ""; print }'
cat /run/adam/data 2>/dev/null
echo '## descriptors'
for f in /proc/$$/fd/*; do
    to=$(readlink "$f") || continue
    case $to in pipe:*) to=pipe ;; */*-output) to='<output>' ;; esac
    echo "${f##*/} $to"
done
echo '## network'; awk -F: 'NR > 2 { print $1 }' /proc/net/dev; awk 'NR > 1 { print $2, $4 }' /proc/net/tcp
"#;

pub(crate) fn a_program_finds_what_it_finds_in_a_box_of_the_go_one() {
    let command = words(&["sh", "-c", LOOK]);
    for (name, described) in [
        ("plain", plain(command.clone())),
        ("full", full(command.clone())),
    ] {
        let at = temporary();
        let given = Given {
            folder: at.path().join("given"),
            held: at.path().join("held"),
        };
        std::fs::create_dir(&given.folder).expect("a folder");
        File::create(&given.held).expect("a file");
        let (here, go) = (Side::new(at.path(), "rust"), Side::new(at.path(), "go"));
        start_here(&described, &given, &here, Tools::default());
        start_in_go(&described, &given, &go, &Tools::default());
        let found = |side: &Side| std::fs::read_to_string(&side.output).expect("the output");
        let (ours, theirs) = (found(&here), found(&go));
        assert!(ours.contains("## network"), "{name}: {ours}");
        assert_eq!(ours, theirs, "{name}");
    }
}
