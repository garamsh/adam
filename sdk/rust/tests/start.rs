//! What a plugin inherits, in a process of its own.

use std::error::Error;
use std::fs::File;
use std::io::{Read, Write, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Output, Stdio};

use adam_contract::plugin::v1beta1::StartInfo;
use adam_contract::start::v1alpha1::Start;
use adam_sdk::start::{Inherited, Started};
use command_fds::{CommandFdExt, FdMapping};
use prost::Message;

/// The plugin itself, where the tests below start this program again.
#[test]
#[ignore = "started by the other tests with the descriptors of a plugin"]
fn a_plugin() -> Result<(), Box<dyn Error>> {
    // Files of this process take the number that was not given.
    let own = if std::env::var_os("ADAM_TEST_OPEN").is_some() {
        8
    } else {
        0
    };
    let _own = (0..own)
        .map(|_| File::open("/dev/null"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut inherited = Inherited::take()?;
    assert!(Inherited::take().is_err(), "took the descriptors twice");
    inherited.halt.write_all(b"halt")?;
    let key = inherited.key.as_ref().map_or("none", |key| key.expose());
    let look = "for n in 3 4 5 6; do if [ -e /dev/fd/$n ]; then echo $n; fi; done";
    let open = Command::new("sh").args(["-c", look]).output()?;
    write!(
        inherited.main,
        "{}|{key}|{}|{}",
        inherited.info.plugin,
        format!("{inherited:?}").contains("sk-"),
        String::from_utf8(open.stdout)?
    )?;
    Ok(())
}

/// The same for a part that is started with a `Start`.
#[test]
#[ignore = "started by the other tests with the descriptors of a part"]
fn a_part() -> Result<(), Box<dyn Error>> {
    let mut started = Started::take()?;
    assert!(Inherited::take().is_err(), "took the descriptors twice");
    let part = &started.part;
    write!(started.main, "{}|{}", part.name, part.internet_limited)?;
    Ok(())
}

struct Ran {
    main: String,
    halt: String,
    output: Output,
}

/// Starts this program as a plugin that inherits everything but one number, and may open files of its
/// own before it takes them.
fn start(key: &[u8], without: Option<i32>, open: bool) -> Result<Ran, Box<dyn Error>> {
    let info = StartInfo {
        plugin: "desk".to_owned(),
        ..StartInfo::default()
    };
    run("a_plugin", &info.encode_to_vec(), key, without, open)
}

fn run(
    program: &str,
    info: &[u8],
    key: &[u8],
    without: Option<i32>,
    open: bool,
) -> Result<Ran, Box<dyn Error>> {
    let (main, mut our_main) = UnixStream::pair()?;
    let (halt, mut our_halt) = UnixStream::pair()?;
    let file = |bytes: &[u8]| -> std::io::Result<OwnedFd> {
        let (read, mut write) = pipe()?;
        write.write_all(bytes)?;
        Ok(read.into())
    };
    let files: [OwnedFd; 4] = [main.into(), halt.into(), file(info)?, file(key)?];
    let mappings = (3..)
        .zip(files)
        .filter(|(number, _)| Some(*number) != without)
        .map(|(child_fd, parent_fd)| FdMapping {
            parent_fd,
            child_fd,
        })
        .collect();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--ignored", "--exact", program, "--nocapture"])
        .stdin(Stdio::null())
        .fd_mappings(mappings)?;
    if open {
        command.env("ADAM_TEST_OPEN", "1");
    }
    let output = command.output()?;
    // The command still holds this side's ends of what the plugin has.
    drop(command);
    let read = |socket: &mut UnixStream| {
        let mut said = String::new();
        socket.read_to_string(&mut said).map(|_| said)
    };
    Ok(Ran {
        main: read(&mut our_main)?,
        halt: read(&mut our_halt)?,
        output,
    })
}

#[test]
fn a_plugin_takes_what_it_was_given_and_passes_nothing_on() -> Result<(), Box<dyn Error>> {
    for (key, want) in [
        ("sk-secret\r\n", "desk|sk-secret|false|"),
        ("", "desk|none|false|"),
        ("\n", "desk|none|false|"),
    ] {
        let ran = start(key.as_bytes(), None, false)?;
        assert!(ran.output.status.success(), "{:?}", ran.output);
        assert_eq!(ran.main, want);
        assert_eq!(ran.halt, "halt");
    }
    Ok(())
}

#[test]
fn a_plugin_without_one_of_them_does_not_start() -> Result<(), Box<dyn Error>> {
    let given = "was not inherited";
    let opened = "was not inherited, and this process opened it";
    let missing = (3..=6).map(|number| (number, false, given));
    for (number, open, want) in missing.chain([(6, true, opened)]) {
        let ran = start(b"sk-secret", Some(number), open)?;
        assert!(!ran.output.status.success());
        let said = String::from_utf8_lossy(&ran.output.stdout).into_owned()
            + &String::from_utf8_lossy(&ran.output.stderr);
        assert!(
            said.contains(&format!("descriptor {number} {want}")),
            "{said}"
        );
    }
    let ran = start(b"sk-\xff", None, false)?;
    assert!(!ran.output.status.success());
    Ok(())
}

#[test]
fn a_part_takes_the_start_it_was_given() -> Result<(), Box<dyn Error>> {
    let start = Start {
        name: "desk".to_owned(),
        internet_limited: true,
        ..Start::default()
    };
    let ran = run("a_part", &start.encode_to_vec(), b"", None, false)?;
    assert!(ran.output.status.success(), "{:?}", ran.output);
    assert_eq!(ran.main, "desk|true");
    Ok(())
}
