//! A fake computer as a person sees it, with the kinds `monitor`, `pointer` and `keyboard`.
//!
//! The monitor shows one color, and another after each click and each text that comes in. What comes in is
//! written to the file of the setting `came`. What happens without the brain is read from the file of the
//! setting `happens`, a line at a time: `paint` shows another color, `size <width> <height>` is a new size
//! of the monitor, and `person comes` and `person goes` are a person who takes the devices and lets go.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

use adam_contract::core::v1alpha1::{End, EndReason, Outcome, StreamEvent};
use adam_contract::keyboard::v1alpha1 as keyboard;
use adam_contract::monitor::v1alpha1 as monitor;
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, Reach, RegisterUnit, StartInfo, StreamPiece, action_report::Report,
    core_to_plugin, plugin_to_core,
};
use adam_contract::pointer::v1alpha1::{self as pointer, Applied, Position, Rect};
use adam_sdk::pool::Pool;
use adam_sdk::receive::Action;
use adam_sdk::session::{Event, Outbox, Session};
use prost::{DecodeError, Message};
use tokio::time::{MissedTickBehavior, interval};

use crate::fake::{FakeError, Faults, forgetful, text_setting};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "clicks-beyond-the-picture",
    "clicks-by-an-old-picture",
    "draws-over-what-is-read",
    "forgets-the-newest-picture",
    "holds-on-at-a-halt",
    "ignores-a-person",
    "ignores-what-changed",
    "says-all-was-entered",
    "stops-pictures-at-a-halt",
    "takes-any-button",
    "takes-any-text",
    "types-on-after-a-cancel",
];

/// Left, right and middle.
const BUTTONS: [u32; 3] = [272, 273, 274];
const MAX_TEXT: usize = 4096;
const TICK: Duration = Duration::from_millis(5);
/// How many bytes of a text are entered in a tick: a person could still stop it.
const TYPED: usize = 16;
/// How many pictures back it can tell what they showed.
const REMEMBERED: usize = 32;

/// A `type` that has not ended.
struct Typing {
    key: String,
    sending: u32,
    text: String,
    entered: usize,
}

/// The numbers of the devices, once they are registered.
#[derive(Clone, Copy)]
struct Numbers {
    monitor: u64,
    pointer: u64,
    keyboard: u64,
    readers: u32,
}

struct Screen {
    out: Outbox,
    faults: Faults,
    came: Option<File>,
    happens: Option<PathBuf>,
    /// How many lines of it were done.
    happened: usize,
    numbers: Option<Numbers>,
    size: monitor::Size,
    color: u32,
    /// Its pictures are in this one, once it has drawn one.
    pool: Option<Pool>,
    pools: u64,
    generation: u64,
    /// The pictures so far.
    pictures: u64,
    /// What the last pictures showed, by their numbers.
    shown: BTreeMap<u64, u32>,
    /// The newest color was not shown yet.
    is_due: bool,
    position: Position,
    buttons: Vec<u32>,
    keys: Vec<u32>,
    person: bool,
    typing: Option<Typing>,
    /// The numbers of the last states of the pointer and the keyboard.
    states: [u64; 2],
}

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: &StartInfo, faults: Faults) -> Result<(), FakeError> {
    let came = text_setting(info, "came")
        .map(|path| OpenOptions::new().create(true).append(true).open(path))
        .transpose()?;
    let named = |kind: &str| format!("{}.{kind}", info.plugin);
    let offer = |kind: &str, values: Vec<u8>| DeviceOffer {
        name: named(kind),
        kind: session.kind(&format!("adam.garam.sh/{kind}/v1alpha1")),
        values: values.into(),
        seen_on: if kind == "monitor" {
            String::new()
        } else {
            named("monitor")
        },
        ..DeviceOffer::default()
    };
    let seen = monitor::Values {
        format: monitor::Format::Xrgb8888.into(),
    };
    let pointed = pointer::Values {
        buttons: BUTTONS.to_vec(),
        checks_unchanged: true,
    };
    let typed = keyboard::Values {
        max_text_bytes: MAX_TEXT as u32,
    };
    let unit = RegisterUnit {
        unit: info.plugin.clone(),
        identity: None,
        devices: vec![
            offer("monitor", seen.encode_to_vec()),
            offer("pointer", pointed.encode_to_vec()),
            offer("keyboard", typed.encode_to_vec()),
        ],
        reach: Reach::Elsewhere.into(),
    };
    session.register(unit).await?;
    let mut screen = Screen {
        out: session.outbox(),
        faults,
        came,
        happens: text_setting(info, "happens").map(PathBuf::from),
        happened: 0,
        numbers: None,
        size: monitor::Size {
            width: 640,
            height: 480,
        },
        color: 1,
        pool: None,
        pools: 0,
        generation: 0,
        pictures: 0,
        shown: BTreeMap::new(),
        is_due: true,
        position: Position::default(),
        buttons: Vec::new(),
        keys: Vec::new(),
        person: false,
        typing: None,
        states: [0; 2],
    };
    let over = serve(&mut session, &mut screen).await;
    // Without a core nobody is told of it.
    let _ = screen.neutral(EndReason::SenderGone).await;
    over
}

async fn serve(session: &mut Session, screen: &mut Screen) -> Result<(), FakeError> {
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => {
                    screen.neutral(EndReason::Halt).await?;
                    if screen.faults.has("stops-pictures-at-a-halt") {
                        screen.pool = None;
                    }
                    session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => {
                    screen.neutral(EndReason::SenderGone).await?;
                    session.halt_done(epoch).await?;
                }
                Event::Act(action) => screen.act(action).await?,
                Event::Message(message) => screen.hear(message).await?,
                // It opens no output, and reads nothing.
                _ => {}
            },
            _ = tick.tick(), if screen.numbers.is_some() => {
                screen.look_outside().await?;
                screen.type_on().await?;
                screen.draw(session.clock().now_ns()).await?;
            }
        }
    }
}

fn ended(outcome: Outcome, reason: EndReason) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        ..End::default()
    }
}

/// Why an action is refused, in one sentence.
struct Refused(EndReason, &'static str);

impl From<DecodeError> for Refused {
    fn from(_: DecodeError) -> Self {
        Self(EndReason::Invalid, "the arguments cannot be read")
    }
}

impl Screen {
    async fn hear(&mut self, message: core_to_plugin::Message) -> Result<(), FakeError> {
        match message {
            core_to_plugin::Message::UnitRegistered(registered) => {
                let [monitor, pointer, keyboard] = registered.device_numbers[..] else {
                    return Err(FakeError::Broken("it got no three numbers".to_owned()));
                };
                self.numbers = Some(Numbers {
                    monitor,
                    pointer,
                    keyboard,
                    readers: registered.slot_readers,
                });
                self.tell_states().await
            }
            core_to_plugin::Message::SlotFree(free) => {
                if let Some(pool) = self.pool.as_mut().filter(|pool| pool.number() == free.pool) {
                    pool.freed(free.slot);
                }
                Ok(())
            }
            core_to_plugin::Message::CancelSending(cancel) => {
                let of = |typing: &Typing| {
                    typing.key == cancel.repeat_key && typing.sending == cancel.sending
                };
                if self.typing.as_ref().is_some_and(of)
                    && !self.faults.has("types-on-after-a-cancel")
                {
                    let reason = if cancel.halt {
                        EndReason::Halt
                    } else {
                        EndReason::Cancel
                    };
                    self.stop_typing(ended(Outcome::Cancelled, reason)).await?;
                }
                Ok(())
            }
            message => Ok(forgetful::answer(&self.out, message).await?),
        }
    }

    // What the brain does.

    async fn act(&mut self, action: Action) -> Result<(), FakeError> {
        let is_pointer = self
            .numbers
            .is_some_and(|numbers| numbers.pointer == action.device_number);
        let did = if is_pointer {
            self.point(&action)
        } else {
            self.key(&action)
        };
        let end = match did {
            Ok(Some(end)) => end,
            // It ends with its last byte.
            Ok(None) => return Ok(()),
            Err(Refused(reason, message)) => End {
                message: message.to_owned(),
                ..ended(Outcome::Failed, reason)
            },
        };
        self.ends(&action.repeat_key, action.sending, end).await?;
        self.tell_states().await
    }

    async fn ends(&self, key: &str, sending: u32, end: End) -> Result<(), FakeError> {
        Ok(forgetful::report(&self.out, key, sending, Report::Ended(end)).await?)
    }

    fn point(&mut self, action: &Action) -> Result<Option<End>, Refused> {
        let arguments = action.arguments.clone();
        match action.r#type.as_str() {
            "move" => {
                let to = pointer::Move::decode(arguments)?.to;
                self.moves(to)?;
            }
            "press" => {
                let button = self.button(pointer::Press::decode(arguments)?.button)?;
                self.button_down(button);
            }
            "release" => {
                let button = self.button(pointer::Release::decode(arguments)?.button)?;
                self.button_up(button);
            }
            "click" => {
                let click = pointer::Click::decode(arguments)?;
                let button = self.button(click.button)?;
                self.still_as(action.observation, click.unchanged)?;
                self.moves(click.at)?;
                for _ in 0..click.count.max(1) {
                    self.button_down(button);
                    self.button_up(button);
                }
            }
            "scroll" => {
                let scroll = pointer::Scroll::decode(arguments)?;
                self.still_as(action.observation, scroll.unchanged)?;
                self.moves(scroll.at)?;
                let Position { x, y } = self.position;
                let (to_right, up) = (scroll.horizontal, scroll.vertical);
                self.note(&format!("scroll {to_right} {up} at {x} {y}"));
            }
            _ => return Err(Refused(EndReason::Invalid, "there is no such action")),
        }
        Ok(Some(End {
            detail: self.applied().into(),
            ..ended(Outcome::Done, EndReason::Unspecified)
        }))
    }

    fn applied(&self) -> Vec<u8> {
        Applied {
            position: Some(self.position),
        }
        .encode_to_vec()
    }

    fn button(&self, button: u32) -> Result<u32, Refused> {
        if BUTTONS.contains(&button) || self.faults.has("takes-any-button") {
            Ok(button)
        } else {
            Err(Refused(EndReason::Invalid, "it has no such button"))
        }
    }

    fn moves(&mut self, to: Option<Position>) -> Result<(), Refused> {
        let to = to.unwrap_or_default();
        // An action that names a picture of another size does not come this far.
        let is_inside = to.x < self.size.width && to.y < self.size.height;
        if !is_inside && !self.faults.has("clicks-beyond-the-picture") {
            return Err(Refused(EndReason::Invalid, "it is not in the picture"));
        }
        self.position = to;
        Ok(())
    }

    /// Whether a part is as it was in this picture, all of which has one color.
    fn still_as(&self, picture: u64, part: Option<Rect>) -> Result<(), Refused> {
        let Some(part) = part else {
            return Ok(());
        };
        let ends_in =
            |from: u32, long: u32, edge: u32| from.checked_add(long).is_some_and(|end| end <= edge);
        if !ends_in(part.x, part.width, self.size.width)
            || !ends_in(part.y, part.height, self.size.height)
        {
            return Err(Refused(
                EndReason::Invalid,
                "the part is not in the picture",
            ));
        }
        if self.shown.get(&picture) != Some(&self.color) && !self.faults.has("ignores-what-changed")
        {
            return Err(Refused(EndReason::Stale, "the part has changed"));
        }
        Ok(())
    }

    fn button_down(&mut self, button: u32) {
        if !self.buttons.contains(&button) {
            self.buttons.push(button);
            let Position { x, y } = self.position;
            self.note(&format!("down {button} at {x} {y}"));
        }
    }

    fn button_up(&mut self, button: u32) {
        if self.buttons.contains(&button) {
            self.buttons.retain(|held| *held != button);
            let Position { x, y } = self.position;
            self.note(&format!("up {button} at {x} {y}"));
            self.paint();
        }
    }

    fn key(&mut self, action: &Action) -> Result<Option<End>, Refused> {
        let arguments = action.arguments.clone();
        match action.r#type.as_str() {
            "press" => {
                let key = keyboard::Press::decode(arguments)?.key.unwrap_or_default();
                if !self.keys.contains(&key.code) {
                    self.keys.push(key.code);
                    self.note(&format!("key {} down", key.code));
                }
            }
            "release" => {
                let code = keyboard::Release::decode(arguments)?.code;
                self.key_up(code);
            }
            "type" => {
                let text = keyboard::Type::decode(arguments)?.text;
                if text.len() > MAX_TEXT && !self.faults.has("takes-any-text") {
                    return Err(Refused(EndReason::Invalid, "the text is too long"));
                }
                if self.typing.is_some() {
                    return Err(Refused(EndReason::Invalid, "another text is being typed"));
                }
                self.typing = Some(Typing {
                    key: action.repeat_key.clone(),
                    sending: action.sending,
                    text,
                    entered: 0,
                });
                return Ok(None);
            }
            _ => return Err(Refused(EndReason::Invalid, "there is no such action")),
        }
        Ok(Some(ended(Outcome::Done, EndReason::Unspecified)))
    }

    fn key_up(&mut self, code: u32) {
        if self.keys.contains(&code) {
            self.keys.retain(|held| *held != code);
            self.note(&format!("key {code} up"));
        }
    }

    /// Enters a part of the text that is being typed.
    async fn type_on(&mut self) -> Result<(), FakeError> {
        let Some(typing) = &mut self.typing else {
            return Ok(());
        };
        let rest = &typing.text[typing.entered..];
        let part: String = {
            let mut until = rest.len().min(TYPED);
            while !rest.is_char_boundary(until) {
                until += 1;
            }
            rest[..until].to_owned()
        };
        typing.entered += part.len();
        let is_over = typing.entered == typing.text.len();
        if !part.is_empty() {
            self.note(&format!("text {}", serde_json::json!(part)));
        }
        if is_over {
            self.paint();
            self.stop_typing(ended(Outcome::Done, EndReason::Unspecified))
                .await?;
        }
        Ok(())
    }

    async fn stop_typing(&mut self, mut end: End) -> Result<(), FakeError> {
        let Some(typing) = self.typing.take() else {
            return Ok(());
        };
        let all = self.faults.has("says-all-was-entered");
        let entered = if all {
            typing.text.len()
        } else {
            typing.entered
        };
        end.detail = keyboard::Entered {
            text_bytes: entered as u32,
        }
        .encode_to_vec()
        .into();
        self.ends(&typing.key, typing.sending, end).await
    }

    // What happens to all of it.

    /// Nothing is held any more, and what runs stops.
    async fn neutral(&mut self, reason: EndReason) -> Result<(), FakeError> {
        if reason != EndReason::Taken && self.faults.has("holds-on-at-a-halt") {
            return Ok(());
        }
        for button in self.buttons.clone() {
            self.button_up(button);
        }
        for code in self.keys.clone() {
            self.key_up(code);
        }
        self.stop_typing(ended(Outcome::Cancelled, reason)).await?;
        self.tell_states().await
    }

    async fn look_outside(&mut self) -> Result<(), FakeError> {
        let text = match &self.happens {
            Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
            None => return Ok(()),
        };
        let whole = text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        let lines: Vec<&str> = whole.skip(self.happened).map(str::trim_end).collect();
        for line in lines {
            self.happened += 1;
            let words: Vec<&str> = line.split(' ').collect();
            match words[..] {
                ["paint"] => self.paint(),
                ["size", width, height] => {
                    let number = |word: &str| word.parse().unwrap_or(1);
                    self.size = monitor::Size {
                        width: number(width),
                        height: number(height),
                    };
                    self.pool = None;
                    self.outdates();
                }
                ["person", how] if !self.faults.has("ignores-a-person") => {
                    self.person = how == "comes";
                    self.outdates();
                    if let Some(numbers) = self.numbers {
                        let worked = [numbers.pointer, numbers.keyboard];
                        self.out.taken(&worked, self.person);
                    }
                    self.neutral(EndReason::Taken).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// What was decided from a picture so far does not hold any more.
    fn outdates(&mut self) {
        if let Some(numbers) = self.numbers
            && !self.faults.has("clicks-by-an-old-picture")
        {
            self.generation += 1;
            self.out.outdate(numbers.monitor);
        }
        self.is_due = true;
    }

    fn paint(&mut self) {
        self.color = self.color.wrapping_add(0x0001_0203) & 0x00ff_ffff;
        self.is_due = true;
    }

    fn note(&mut self, line: &str) {
        // Without the file nobody asks for it.
        let written: io::Result<()> = self
            .came
            .as_mut()
            .map_or(Ok(()), |came| writeln!(came, "{line}"));
        if let Err(error) = written {
            eprintln!("fake screen: {error}");
        }
    }

    // What the brain sees.

    /// Shows the newest color, once a slot is free.
    async fn draw(&mut self, now_ns: i64) -> Result<(), FakeError> {
        let Some(numbers) = self.numbers.filter(|_| self.is_due) else {
            return Ok(());
        };
        let stride = self.size.width * 4;
        if self.pool.is_none() {
            if self.faults.has("stops-pictures-at-a-halt") && self.pools > 0 {
                return Ok(());
            }
            self.pools += 1;
            let slot_bytes = stride as usize * self.size.height as usize;
            let pool = Pool::new(self.pools, numbers.readers, slot_bytes)?;
            let (offer, file) = pool.offer(numbers.monitor, "picture")?;
            self.out.open_pool(offer, file).await?;
            self.pool = Some(pool);
        }
        let Some(pool) = &mut self.pool else {
            return Ok(());
        };
        if self.faults.has("draws-over-what-is-read") {
            pool.freed(0);
        }
        let color = self.color.to_le_bytes();
        let slot = pool.write(|pixels| {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                *pixel = color;
            }
            pixels.len()
        });
        if slot.is_none() {
            self.is_due = !self.faults.has("forgets-the-newest-picture");
            return Ok(());
        }
        self.is_due = false;
        self.pictures += 1;
        self.shown.insert(self.pictures, self.color);
        if self.shown.len() > REMEMBERED {
            self.shown.pop_first();
        }
        let picture = monitor::Picture {
            size: Some(self.size),
            stride,
            ..monitor::Picture::default()
        };
        self.tell(StreamEvent {
            device_number: numbers.monitor,
            stream: "picture".to_owned(),
            sequence: self.pictures,
            generation: self.generation,
            happened_ns: now_ns,
            data: picture.encode_to_vec().into(),
            slot,
            ..StreamEvent::default()
        })
        .await
    }

    async fn tell_states(&mut self) -> Result<(), FakeError> {
        let Some(numbers) = self.numbers else {
            return Ok(());
        };
        let pointer = pointer::State {
            position: Some(self.position),
            held: self.buttons.clone(),
            person: self.person,
        };
        let keyboard = keyboard::State {
            held: self.keys.clone(),
            person: self.person,
        };
        let states = [
            (numbers.pointer, pointer.encode_to_vec()),
            (numbers.keyboard, keyboard.encode_to_vec()),
        ];
        for (at, (device_number, data)) in states.into_iter().enumerate() {
            self.states[at] += 1;
            self.tell(StreamEvent {
                device_number,
                stream: "state".to_owned(),
                sequence: self.states[at],
                data: data.into(),
                ..StreamEvent::default()
            })
            .await?;
        }
        Ok(())
    }

    async fn tell(&self, event: StreamEvent) -> Result<(), FakeError> {
        let piece = StreamPiece { event: Some(event) };
        let message = plugin_to_core::Message::StreamPiece(piece);
        Ok(self.out.send(message).await?)
    }
}
