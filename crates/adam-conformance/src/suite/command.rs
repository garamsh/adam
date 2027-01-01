//! The suite of the kind `command`: the program under test is a connection that registers a device of
//! it, whose commands start in the check's folder.

use std::time::Duration;

use adam_contract::command::v1alpha1::{
    Output, Signal, SignalFailure, SignalFailureReason, Start, StartEnd, StartFailure,
    StartFailureReason, start_end::How,
};
use adam_contract::core::v1alpha1::{Device, End, EndReason, Outcome as Ended};
use adam_contract::plugin::v1alpha1::{
    CancelSending, FollowOutput, Halt, OpenSending, Release, action_report::Report, core_to_plugin,
    halt_to_plugin, open_answer::Answer, plugin_to_core,
};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::connection::{self, Trace, erased, forgotten, reports};
use crate::suite::mail::SOON;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

#[derive(Clone, Copy)]
struct Touch;

impl Trace for Touch {
    const KIND: &'static str = "command";
    const ACTION: &'static str = "start";
    fn arguments(self, _: &Bench, _: &Device, name: &str) -> Vec<u8> {
        script(&format!("touch {name}")).encode_to_vec()
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(Touch);
    checks.extend([
        Check::new("a command runs and tells its output and its end", runs),
        Check::new("a command that fails is done, with its status", fails),
        Check::new("a command starts in its folder with its environment", place),
        Check::new("a folder that is not there is a failure", no_folder),
        Check::new("a signal reaches the command and all it started", signal),
        Check::new("a signal that is none, or for nothing, fails", no_signal),
        Check::new("the same sending twice starts one command", twice),
        Check::new("a command outlives the connection", outlives),
        Check::new(
            "a command that ended while nobody looked has its end",
            ended_away,
        ),
        Check::new(
            "what was answered as not started never starts, however late it comes",
            late_sending,
        ),
        Check::new("the next sending of a key starts", next_sending),
        Check::new("a cancel stops a command, and only that one", cancel),
        Check::new("a halt stops every command", halt),
        Check::new("a halt names a command that has not ended", halt_unended),
        Check::new(
            "a halt during a long cut stops the command when it is found again",
            halt_after_cut,
        ),
        Check::new("a release leaves a running command alone", release),
        Check::new("output is sent again from where it is asked", follow),
        Check::new("a key that is let go is forgotten", let_go),
        Check::new(
            "what a forgotten conversation ran ends, and its outputs are gone",
            erase,
        ),
    ]);
    checks
}

fn script(text: &str) -> Start {
    Start {
        script: text.to_owned(),
        ..Start::default()
    }
}

fn detail(end: &End) -> StartEnd {
    StartEnd::decode(end.detail.clone()).unwrap_or_default()
}

async fn there(bench: &Bench, name: &str) -> Outcome {
    let waited = tokio::time::timeout(SOON, async {
        while !bench.work.exists(name)? {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    });
    waited
        .await
        .unwrap_or_else(|_| Err(Failure(format!("{name} was never made"))))
}

/// A command that says that it runs, by the file `<key>.up`, and then waits for the file `<key>.go`.
fn waiting(key: &str) -> Start {
    script(&format!(
        "echo run >> {key}.runs; echo first; touch {key}.up; \
         while [ ! -e {key}.go ]; do sleep 0.02; done; echo last"
    ))
}

async fn start_waiting(
    bench: &Bench,
    played: &Played,
    device: &Device,
    key: &str,
) -> Result<(), Failure> {
    played.act(played.action(device, "start", &waiting(key), key, 1));
    there(bench, &format!("{key}.up")).await
}

fn go(bench: &Bench, key: &str) -> Outcome {
    Ok(bench.work.write(&format!("{key}.go"), "")?)
}

fn runs_of(bench: &Bench, key: &str) -> Result<usize, Failure> {
    let runs = bench.work.read_text(&format!("{key}.runs"))?;
    Ok(runs.map_or(0, |text| text.lines().count()))
}

fn ask(device: &str, key: &str, output_from: u64) -> OpenSending {
    OpenSending {
        repeat_key: key.to_owned(),
        sending: 1,
        device: device.to_owned(),
        r#type: "start".to_owned(),
        output_from,
    }
}

async fn answer(played: &Played, key: &str) -> Result<Answer, Failure> {
    played
        .mail
        .wait(
            &format!("an answer about {key}"),
            |message| match &message.message {
                Some(plugin_to_core::Message::OpenAnswer(answer)) if answer.repeat_key == key => {
                    answer.answer.clone()
                }
                _ => None,
            },
        )
        .await
}

fn is_end(end: &End, outcome: Ended, reason: EndReason) -> Outcome {
    ensure(
        end.outcome() == outcome && end.reason() == reason,
        format!(
            "it ended {:?}, {:?}: {}",
            end.outcome(),
            end.reason(),
            end.message
        ),
    )
}

fn ended(end: Option<End>) -> Result<End, Failure> {
    end.ok_or_else(|| Failure("it was reported as not started".to_owned()))
}

async fn runs(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let count = 5000;
    let text = format!("for i in $(seq {count}); do echo line $i; done; echo over >&2");
    let end = played.done(&device, "start", &script(&text), "a").await?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    let detail = detail(&end);
    ensure(
        detail.how == Some(How::ExitStatus(0)),
        format!("it ended by {:?}", detail.how),
    )?;
    let mut wanted: String = (1..=count).map(|i| format!("line {i}\n")).collect();
    wanted.push_str("over\n");
    let size = u64::try_from(wanted.len())?;
    ensure(
        detail.output_bytes == size && detail.dropped_bytes == 0,
        format!("it counts {} bytes and not {size}", detail.output_bytes),
    )?;
    let wanted = wanted.as_bytes();
    ensure(
        !detail.head.is_empty() && wanted.starts_with(&detail.head),
        "the head is not the start of the output",
    )?;
    ensure(
        !detail.tail.is_empty() && wanted.ends_with(&detail.tail),
        "the tail is not the end of the output",
    )?;
    let mut next = 0;
    let mut heard = false;
    let mut all = Vec::new();
    for report in reports(&played, "a") {
        match report {
            Report::Running(_) => {
                ensure(
                    !heard && all.is_empty(),
                    "that it runs is told late or twice",
                )?;
                heard = true;
            }
            Report::Output(piece) => {
                let data = Output::decode(piece.data)?.data;
                let after = piece.offset + u64::try_from(data.len())?;
                ensure(
                    piece.offset == next && piece.next_offset == after,
                    format!("a piece from {} comes after byte {next}", piece.offset),
                )?;
                next = after;
                all.extend_from_slice(&data);
            }
            other => return Err(Failure(format!("a second end: {other:?}"))),
        }
    }
    ensure(heard, "it did not tell that the command runs")?;
    ensure(all == wanted, "the pieces are not the output")
}

async fn fails(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let end = played
        .done(&device, "start", &script("exit 3"), "a")
        .await?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    let how = detail(&end).how;
    ensure(
        how == Some(How::ExitStatus(3)),
        format!("it ended by {how:?}"),
    )
}

async fn place(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    bench.work.make_folder("inner")?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let start = Start {
        script: "echo \"$WORD\"; touch here".to_owned(),
        folder: "inner".to_owned(),
        environment: [("WORD".to_owned(), "two words".to_owned())].into(),
    };
    let end = played.done(&device, "start", &start, "a").await?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    ensure(
        detail(&end).head == "two words\n",
        "the environment did not reach it",
    )?;
    ensure(
        bench.work.exists("inner/here")?,
        "it started in another folder",
    )
}

async fn no_folder(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let start = Start {
        folder: "nowhere".to_owned(),
        ..script("true")
    };
    let end = played.done(&device, "start", &start, "a").await?;
    is_end(&end, Ended::Failed, EndReason::Kind)?;
    let reason = StartFailure::decode(end.detail)?.reason();
    ensure(
        reason == StartFailureReason::Folder,
        format!("the reason is {reason:?}"),
    )
}

async fn signal(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    // The child outlives its parent unless the signal is for the group.
    let text = "sh -c 'touch a.up; sleep 1.5; touch child' & wait";
    played.act(played.action(&device, "start", &script(text), "a", 1));
    there(&bench, "a.up").await?;
    let signal = Signal {
        start_key: "a".to_owned(),
        signal: "TERM".to_owned(),
    };
    let end = played.done(&device, "signal", &signal, "b").await?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    let how = detail(&end).how;
    ensure(how == Some(How::Signal(15)), format!("it ended by {how:?}"))?;
    // Longer than the child would have slept.
    tokio::time::sleep(Duration::from_secs(2)).await;
    ensure(
        !bench.work.exists("child")?,
        "what the command had started went on",
    )
}

async fn no_signal(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    for (key, of, name, wanted) in [
        ("b", "a", "NONSENSE", SignalFailureReason::UnknownSignal),
        ("c", "nobody", "TERM", SignalFailureReason::NotRunning),
    ] {
        let signal = Signal {
            start_key: of.to_owned(),
            signal: name.to_owned(),
        };
        let end = played.done(&device, "signal", &signal, key).await?;
        is_end(&end, Ended::Failed, EndReason::Kind)?;
        let reason = SignalFailure::decode(end.detail)?.reason();
        ensure(reason == wanted, format!("the reason is {reason:?}"))?;
    }
    go(&bench, "a")?;
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)
}

async fn twice(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    played.act(played.action(&device, "start", &waiting("a"), "a", 1));
    played.done(&device, "start", &script("true"), "b").await?;
    go(&bench, "a")?;
    played.end_of("a", 1).await?;
    // And once more when it has ended.
    played.act(played.action(&device, "start", &waiting("a"), "a", 1));
    played.done(&device, "start", &script("true"), "c").await?;
    let runs = runs_of(&bench, "a")?;
    ensure(runs == 1, format!("the command ran {runs} times"))
}

async fn outlives(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    let identity = played.unit.identity.clone();
    bench.kill().await?;
    let played = bench.connect(vec![ask(&device.name, "a", 6)]).await?;
    ensure(
        played.unit.identity == identity && identity.is_some_and(|i| i.mark.len() >= 16),
        "it has another identity after a restart, or no mark",
    )?;
    match answer(&played, "a").await? {
        Answer::Running(_) => {}
        other => return Err(Failure(format!("the answer is {other:?}"))),
    }
    go(&bench, "a")?;
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    ensure(
        detail(&end).head == "first\nlast\n",
        "the output is not whole",
    )?;
    let rest: Vec<u8> = reports(&played, "a")
        .into_iter()
        .filter_map(|report| match report {
            Report::Output(piece) if piece.offset >= 6 => Output::decode(piece.data).ok(),
            _ => None,
        })
        .flat_map(|output| output.data)
        .collect();
    ensure(
        rest == b"last\n",
        "the output did not go on from where it was asked",
    )?;
    let runs = runs_of(&bench, "a")?;
    ensure(runs == 1, format!("the command ran {runs} times"))
}

async fn ended_away(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    bench.kill().await?;
    let text = "while [ ! -e over ]; do sleep 0.02; done";
    go(&bench, "a")?;
    // The command is over once its last word is in the file that it named.
    let played = bench.connect(vec![ask(&device.name, "a", 0)]).await?;
    played.act(played.action(&device_now(&played)?, "start", &script(text), "b", 1));
    bench.work.write("over", "")?;
    let end = match answer(&played, "a").await? {
        Answer::Ended(end) => end,
        Answer::Running(_) => ended(played.end_of("a", 1).await?)?,
        other => return Err(Failure(format!("the answer is {other:?}"))),
    };
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    bench.kill().await?;
    // Now it has ended for certain.
    let played = bench.connect(vec![ask(&device.name, "a", 0)]).await?;
    match answer(&played, "a").await? {
        Answer::Ended(again) if detail(&again) == detail(&end) => Ok(()),
        other => Err(Failure(format!("the second answer is {other:?}"))),
    }
}

fn device_now(played: &Played) -> Result<Device, Failure> {
    played.device("command")
}

async fn late_sending(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(vec![ask("subject.command", "a", 0)]).await?;
    let device = played.device("command")?;
    match answer(&played, "a").await? {
        Answer::NotStarted(_) => {}
        other => return Err(Failure(format!("the answer is {other:?}"))),
    }
    // The message was only slow.
    played.act(played.action(&device, "start", &script("touch late"), "a", 1));
    played
        .done(&device, "start", &script("sleep 0.3"), "b")
        .await?;
    ensure(
        !bench.work.exists("late")?,
        "a sending that was answered as not started has started",
    )
}

async fn next_sending(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(vec![ask("subject.command", "a", 0)]).await?;
    let device = played.device("command")?;
    answer(&played, "a").await?;
    played.act(played.action(&device, "start", &script("touch second"), "a", 2));
    let end = ended(played.end_of("a", 2).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)?;
    ensure(
        bench.work.exists("second")?,
        "the second sending did not run",
    )
}

fn cancel_of(played: &Played, key: &str, halt: bool) -> core_to_plugin::Message {
    core_to_plugin::Message::CancelSending(CancelSending {
        unit: played.unit.unit.clone(),
        repeat_key: key.to_owned(),
        sending: 1,
        halt,
    })
}

async fn cancel(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    start_waiting(&bench, &played, &device, "b").await?;
    played.tell(cancel_of(&played, "nobody", false));
    played.tell(cancel_of(&played, "a", false));
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Cancelled, EndReason::Cancel)?;
    go(&bench, "b")?;
    let end = ended(played.end_of("b", 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)
}

async fn halt(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    start_waiting(&bench, &played, &device, "b").await?;
    played.tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 3 }));
    played.halt_done(3).await?;
    for key in ["a", "b"] {
        let end = ended(played.end_of(key, 1).await?)?;
        is_end(&end, Ended::Cancelled, EndReason::Halt)?;
    }
    Ok(())
}

/// One command takes no notice of SIGTERM, so it runs on for longer than the answer may take.
async fn halt_unended(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let Start { script: wait, .. } = waiting("a");
    let deaf = script(&format!("trap '' TERM; {wait}"));
    played.act(played.action(&device, "start", &deaf, "a", 1));
    there(&bench, "a.up").await?;
    played.tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 3 }));
    let done = played.halt_done(3).await?;
    let named: Vec<_> = done.unconfirmed.iter().map(|s| &s.repeat_key).collect();
    ensure(named == ["a"], "it does not name the command that runs")?;
    ensure(
        done.unconfirmed.iter().all(|stop| stop.reason.len() <= 200),
        "a reason has more than 200 bytes",
    )?;
    go(&bench, "a")?;
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Cancelled, EndReason::Halt)
}

/// The core had written `uncertain` before the halt, and stops the command when the unit is back.
async fn halt_after_cut(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    bench.kill().await?;
    bench.epoch = 4;
    let played = bench.connect(vec![ask(&device.name, "a", 0)]).await?;
    match answer(&played, "a").await? {
        Answer::Running(_) => {}
        other => return Err(Failure(format!("the answer is {other:?}"))),
    }
    played.tell(cancel_of(&played, "a", true));
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Cancelled, EndReason::Halt)
}

async fn release(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    played.tell_halt(halt_to_plugin::Message::Release(Release {
        device_numbers: vec![device.number],
        epoch: 3,
        handed_over: false,
    }));
    played.halt_done(3).await?;
    go(&bench, "a")?;
    let end = ended(played.end_of("a", 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)
}

async fn follow(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    start_waiting(&bench, &played, &device, "a").await?;
    let first = |report: &Report| match report {
        Report::Output(piece) if piece.offset == 0 => Some(()),
        _ => None,
    };
    played.report_of("a", 1, "the first piece", first).await?;
    played.tell(core_to_plugin::Message::FollowOutput(FollowOutput {
        unit: played.unit.unit.clone(),
        repeat_key: "a".to_owned(),
        sending: 1,
        from_offset: 0,
    }));
    played
        .report_of("a", 1, "the first piece once more", first)
        .await?;
    go(&bench, "a")?;
    played.end_of("a", 1).await?;
    Ok(())
}

async fn let_go(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    played.done(&device, "start", &script("true"), "a").await?;
    forgotten(&played, "a").await
}

/// One of its commands has ended, the core let go of another, and a third does not want to end.
async fn erase(subject: Subject) -> Outcome {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("command")?;
    let [over, left, deaf] = ["1", "2", "3"].map(|n| format!("oldconversat-{n}"));
    let other = "newconversat-1";
    let mut outputs = Vec::new();
    for key in [&over, &left] {
        let end = played
            .done(&device, "start", &script("echo said"), key)
            .await?;
        outputs.push(detail(&end).output_path);
    }
    forgotten(&played, &left).await?;
    let endless = "trap '' TERM; touch up; while echo >> ticks; do sleep 0.02; done";
    played.act(played.action(&device, "start", &script(endless), &deaf, 1));
    there(&bench, "up").await?;
    start_waiting(&bench, &played, &device, other).await?;

    erased(&played, "oldconversat-").await?;

    let ticks = |bench: &Bench| -> Result<usize, Failure> {
        let ticks = bench.work.read_text("ticks")?;
        Ok(ticks.map_or(0, |ticks| ticks.len()))
    };
    let before = ticks(&bench)?;
    let listing = format!("ls {} 2>/dev/null; true", outputs.join(" "));
    let end = played
        .done(&device, "start", &script(&listing), "newconversat-2")
        .await?;
    let found = String::from_utf8_lossy(&detail(&end).head).into_owned();
    ensure(found.is_empty(), format!("there still is {found}"))?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    ensure(ticks(&bench)? == before, "a command of it still runs")?;
    let ends = reports(&played, &deaf);
    let ends = ends.iter().any(|one| matches!(one, Report::Ended(_)));
    ensure(!ends, "an end is told that nobody waits for")?;
    go(&bench, other)?;
    let end = ended(played.end_of(other, 1).await?)?;
    is_end(&end, Ended::Done, EndReason::Unspecified)
}
