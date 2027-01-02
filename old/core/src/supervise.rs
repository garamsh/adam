//! When a plugin is started, pinged and ended, and when the launcher counts as hung. The core
//! decides, the launcher does (`docs/architecture/plugins.md`).
//!
//! Everything here is told the time and says what to do; it reads no clock and writes to no socket.

const MS: i64 = 1_000_000;
const SECOND: i64 = 1000 * MS;

/// A [`Do::Ping`] comes this often.
pub const PING_EVERY_NS: i64 = 2 * SECOND;
/// Without a Pong for this long a plugin hangs.
pub const LOST_AFTER_NS: i64 = 8 * SECOND;
/// A plugin says Hello within this time of its start.
pub const HELLO_WITHIN_NS: i64 = 10 * SECOND;
/// A launcher that has not said `PluginStarted` has this long for the start: it starts one plugin
/// at a time, so one may wait for those before it.
pub const START_WITHIN_NS: i64 = 120 * SECOND;
/// A plugin answers a halt or a release within this time.
pub const HALT_WITHIN_NS: i64 = 3 * SECOND;
/// The core asks the launcher what runs this often.
pub const LIST_EVERY_NS: i64 = 5 * SECOND;
/// Without an answer for this long the launcher hangs.
pub const LAUNCHER_HUNG_AFTER_NS: i64 = 15 * SECOND;
/// The longest wait before a plugin that keeps ending is started again.
pub const LONGEST_DELAY_NS: i64 = 30 * SECOND;
/// A plugin that ran this long is started again at once.
const STEADY_AFTER_NS: i64 = 60 * SECOND;

/// What the core has to do about a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    /// Ask the launcher to start it under this new name, with new sockets.
    Start {
        /// Names this start for good.
        instance: String,
    },
    /// Ask the launcher to end it at once: it hangs, or its socket is of no more use.
    End {
        /// Which start of it.
        instance: String,
    },
    /// Send a Ping with this number.
    Ping {
        /// One more each time.
        number: u64,
    },
}

#[derive(Debug)]
enum State {
    /// Not running. Started at `from_ns` or later.
    Down { from_ns: i64 },
    /// Asked of the launcher, and no Hello yet.
    Starting {
        instance: String,
        since_ns: i64,
        /// The launcher said that it runs, at `since_ns`.
        started: bool,
    },
    Running {
        instance: String,
        since_ns: i64,
        pong_ns: i64,
        ping_ns: i64,
        halt: Option<Unanswered>,
    },
    /// Asked to be ended, and not ended yet.
    Ending {
        instance: String,
        /// Since when it ran, if it did.
        ran_since_ns: Option<i64>,
    },
}

/// The halts that a plugin has yet to answer, by their epochs.
#[derive(Clone, Copy, Debug)]
struct Unanswered {
    oldest: u64,
    newest: u64,
    by_ns: i64,
}

/// The watch over one plugin.
#[derive(Debug)]
pub struct Plugin {
    /// Makes the names of its starts differ from those of another run.
    prefix: String,
    starts: u64,
    pings: u64,
    /// The newest Ping that was answered.
    ponged: u64,
    failures: u32,
    /// Only [`Plugin::attached`] starts it.
    held: bool,
    state: State,
}

impl Plugin {
    /// A plugin that has not been started. `prefix` differs in each run of the core.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            starts: 0,
            pings: 0,
            ponged: 0,
            failures: 0,
            held: false,
            state: State::Down { from_ns: i64::MIN },
        }
    }

    /// One that the host holds. It is never due to be started: the host attaches it.
    pub fn held(prefix: impl Into<String>) -> Self {
        Self {
            held: true,
            ..Self::new(prefix)
        }
    }

    /// The host attached it, and its Hello is awaited from now on. Returns the name of this start.
    /// The one before has to be over.
    pub fn attached(&mut self, now_ns: i64) -> String {
        self.starts += 1;
        let instance = format!("{}-{}", self.prefix, self.starts);
        self.state = State::Starting {
            instance: instance.clone(),
            since_ns: now_ns,
            started: true,
        };
        instance
    }

    /// The name of the present start, while there is one.
    pub fn instance(&self) -> Option<&str> {
        match &self.state {
            State::Down { .. } => None,
            State::Starting { instance, .. }
            | State::Running { instance, .. }
            | State::Ending { instance, .. } => Some(instance),
        }
    }

    /// How often it was started.
    pub fn starts(&self) -> u64 {
        self.starts
    }

    /// Whether it has said Hello and is not being ended.
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    /// What is due now.
    pub fn tick(&mut self, now_ns: i64) -> Option<Do> {
        match &mut self.state {
            State::Down { from_ns } if !self.held && now_ns >= *from_ns => {
                self.starts += 1;
                let instance = format!("{}-{}", self.prefix, self.starts);
                self.state = State::Starting {
                    instance: instance.clone(),
                    since_ns: now_ns,
                    started: false,
                };
                Some(Do::Start { instance })
            }
            State::Starting {
                since_ns, started, ..
            } if now_ns - *since_ns
                >= if *started {
                    HELLO_WITHIN_NS
                } else {
                    START_WITHIN_NS
                } =>
            {
                self.end()
            }
            State::Running { pong_ns, halt, .. }
                if now_ns - *pong_ns >= LOST_AFTER_NS
                    || halt.is_some_and(|halt| now_ns >= halt.by_ns) =>
            {
                self.end()
            }
            State::Running { ping_ns, .. } if now_ns - *ping_ns >= PING_EVERY_NS => {
                *ping_ns = now_ns;
                self.pings += 1;
                Some(Do::Ping { number: self.pings })
            }
            _ => None,
        }
    }

    /// What ended it so far was no fault of its own, so its next start does not wait.
    pub fn start_at_once(&mut self) {
        self.failures = 0;
    }

    /// Ends the present start: the plugin broke the contract, or one of its sockets closed.
    pub fn end(&mut self) -> Option<Do> {
        let (instance, ran_since_ns) = match &self.state {
            State::Starting { instance, .. } => (instance.clone(), None),
            State::Running {
                instance, since_ns, ..
            } => (instance.clone(), Some(*since_ns)),
            State::Down { .. } | State::Ending { .. } => return None,
        };
        self.state = State::Ending {
            instance: instance.clone(),
            ran_since_ns,
        };
        Some(Do::End { instance })
    }

    /// The launcher says that this start runs: the time for its Hello begins.
    pub fn started(&mut self, instance: &str, now_ns: i64) {
        if let State::Starting {
            instance: of,
            since_ns,
            started,
        } = &mut self.state
            && of == instance
            && !*started
        {
            *since_ns = now_ns;
            *started = true;
        }
    }

    /// The plugin said Hello. Says whether that was awaited.
    pub fn hello(&mut self, now_ns: i64) -> bool {
        let State::Starting { instance, .. } = &self.state else {
            return false;
        };
        self.state = State::Running {
            instance: instance.clone(),
            since_ns: now_ns,
            pong_ns: now_ns,
            ping_ns: now_ns,
            halt: None,
        };
        true
    }

    /// The plugin answered a Ping. A Pong of a Ping that was never sent counts for nothing, nor
    /// does one that was counted or is older than one that was.
    pub fn pong(&mut self, number: u64, now_ns: i64) {
        if let State::Running { pong_ns, .. } = &mut self.state
            && number > self.ponged
            && number <= self.pings
        {
            self.ponged = number;
            *pong_ns = now_ns;
        }
    }

    /// A Halt or a Release of this epoch was sent to it. A second one does not move the time of
    /// the first.
    pub fn halt_sent(&mut self, epoch: u64, now_ns: i64) {
        if let State::Running { halt, .. } = &mut self.state {
            let waited = halt.get_or_insert(Unanswered {
                oldest: epoch,
                newest: epoch,
                by_ns: now_ns + HALT_WITHIN_NS,
            });
            waited.newest = epoch;
        }
    }

    /// Whether a Halt or a Release that was sent to it has no answer yet.
    pub fn owes_halt_done(&self) -> bool {
        matches!(&self.state, State::Running { halt: Some(_), .. })
    }

    /// The plugin said that it told its devices to stop for this epoch. An answer to the newest
    /// ends the wait; one to an older that is waited for gives the newer ones their own time.
    pub fn halt_done(&mut self, epoch: u64, now_ns: i64) {
        if let State::Running { halt, .. } = &mut self.state
            && let Some(waited) = halt
            && (waited.oldest..=waited.newest).contains(&epoch)
        {
            if epoch == waited.newest {
                *halt = None;
            } else {
                waited.oldest = epoch + 1;
                waited.by_ns = now_ns + HALT_WITHIN_NS;
            }
        }
    }

    /// The core was not looking for this long, so none of it counts against the plugin.
    pub fn not_watched(&mut self, lost_ns: i64) {
        match &mut self.state {
            State::Starting { since_ns, .. } => *since_ns += lost_ns,
            State::Running { pong_ns, halt, .. } => {
                *pong_ns += lost_ns;
                if let Some(waited) = halt {
                    waited.by_ns += lost_ns;
                }
            }
            State::Down { .. } | State::Ending { .. } => {}
        }
    }

    /// The launcher says that this start is over, or that it never ran. News of an earlier start is
    /// left aside.
    pub fn ended(&mut self, instance: &str, now_ns: i64) -> bool {
        if self.instance() != Some(instance) {
            return false;
        }
        let ran_since = match self.state {
            State::Running { since_ns, .. } => Some(since_ns),
            State::Ending { ran_since_ns, .. } => ran_since_ns,
            State::Down { .. } | State::Starting { .. } => None,
        };
        let steady = ran_since.is_some_and(|since| now_ns - since >= STEADY_AFTER_NS);
        if steady {
            self.failures = 0;
        }
        let delay = match self.failures {
            0 => 0,
            n => SECOND
                .saturating_mul(1 << (n - 1).min(5))
                .min(LONGEST_DELAY_NS),
        };
        self.failures = self.failures.saturating_add(1);
        self.state = State::Down {
            from_ns: now_ns.saturating_add(delay),
        };
        true
    }
}

/// The watch over the launcher.
#[derive(Debug)]
pub struct Launcher {
    answered_ns: i64,
    asked_ns: Option<i64>,
}

impl Launcher {
    /// A core that starts counts from now.
    pub fn new(now_ns: i64) -> Self {
        Self {
            answered_ns: now_ns,
            asked_ns: None,
        }
    }

    /// Whether it is time to ask what runs. Asking is noted.
    pub fn ask(&mut self, now_ns: i64) -> bool {
        let due = self
            .asked_ns
            .is_none_or(|asked| now_ns - asked >= LIST_EVERY_NS);
        if due {
            self.asked_ns = Some(now_ns);
        }
        due
    }

    /// The core was not looking for this long, so none of it counts against the launcher.
    pub fn not_watched(&mut self, lost_ns: i64) {
        self.answered_ns += lost_ns;
    }

    /// Something came from it in answer.
    pub fn answered(&mut self, now_ns: i64) {
        self.answered_ns = now_ns;
    }

    /// A new connection to it: it is asked at once. Its silence still counts from the last answer.
    pub fn connected(&mut self) {
        self.asked_ns = None;
    }

    /// Whether the status says that it does not answer.
    pub fn hung(&self, now_ns: i64) -> bool {
        now_ns - self.answered_ns >= LAUNCHER_HUNG_AFTER_NS
    }
}
