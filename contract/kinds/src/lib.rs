//! The common kinds of Adam in their forms of the Link contract: their messages, the numbers of their
//! actions and streams, and their packages. Without `std`, as `adam-link` is. A part names the kinds
//! it has; the core names none, and cannot depend on this crate.
#![no_std]

extern crate alloc;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/kinds.rs"));
}

mod digests {
    include!(concat!(env!("OUT_DIR"), "/digests.rs"));
}

/// What a part says of a common kind when it registers a device of it, and what it sends to a core that
/// does not know the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Common {
    /// `<owner's domain>/<kind>/<version>`.
    pub name: &'static str,
    /// Raised with each compatible addition.
    pub minor: u32,
    /// The first 8 bytes, little-endian, of the SHA-256 of `package`.
    pub digest: u64,
    /// The package: the serialized descriptors of the kind's own files.
    pub package: &'static [u8],
}

/// The kind `command`: programs run by a shell on a computer.
pub mod command {
    pub use crate::generated::adam::command::v1beta2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/command/v1beta2",
        minor: 0,
        digest: crate::digests::COMMAND,
        package: include_bytes!("../packages/command.v1beta2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `start`.
        pub const START: u32 = 1;
        /// The action `signal`.
        pub const SIGNAL: u32 = 2;
    }
}

/// The kind `files`: the files of a computer.
pub mod files {
    pub use crate::generated::adam::files::v1beta2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/files/v1beta2",
        minor: 0,
        digest: crate::digests::FILES,
        package: include_bytes!("../packages/files.v1beta2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `read`.
        pub const READ: u32 = 1;
        /// The action `write`.
        pub const WRITE: u32 = 2;
        /// The action `remove`.
        pub const REMOVE: u32 = 3;
        /// The action `list`.
        pub const LIST: u32 = 4;
        /// The action `search`.
        pub const SEARCH: u32 = 5;
    }
}

/// The kind `keyboard`: keys that go to whatever has the focus.
pub mod keyboard {
    pub use crate::generated::adam::keyboard::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/keyboard/v1alpha2",
        minor: 0,
        digest: crate::digests::KEYBOARD,
        package: include_bytes!("../packages/keyboard.v1alpha2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `press`.
        pub const PRESS: u32 = 1;
        /// The action `release`.
        pub const RELEASE: u32 = 2;
        /// The action `type`.
        pub const TYPE: u32 = 3;
    }

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `state`.
        pub const STATE: u32 = 1;
    }
}

/// The kind `microphone`: where a brain hears sound.
pub mod microphone {
    pub use crate::generated::adam::microphone::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/microphone/v1alpha2",
        minor: 0,
        digest: crate::digests::MICROPHONE,
        package: include_bytes!("../packages/microphone.v1alpha2.binpb"),
    };

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `sound`.
        pub const SOUND: u32 = 1;
    }
}

/// The kind `monitor`: what a brain sees of a computer, a phone or a browser.
pub mod monitor {
    pub use crate::generated::adam::monitor::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/monitor/v1alpha2",
        minor: 0,
        digest: crate::digests::MONITOR,
        package: include_bytes!("../packages/monitor.v1alpha2.binpb"),
    };

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `picture`.
        pub const PICTURE: u32 = 1;
    }
}

/// The kind `pointer`: a mouse, or a finger that is used as one.
pub mod pointer {
    pub use crate::generated::adam::pointer::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/pointer/v1alpha2",
        minor: 0,
        digest: crate::digests::POINTER,
        package: include_bytes!("../packages/pointer.v1alpha2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `move`.
        pub const MOVE: u32 = 1;
        /// The action `press`.
        pub const PRESS: u32 = 2;
        /// The action `release`.
        pub const RELEASE: u32 = 3;
        /// The action `click`.
        pub const CLICK: u32 = 4;
        /// The action `scroll`.
        pub const SCROLL: u32 = 5;
    }

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `state`.
        pub const STATE: u32 = 1;
    }
}

/// The kind `skills`: texts that say how a piece of work is done.
pub mod skills {
    pub use crate::generated::adam::skills::v1alpha1::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/skills/v1alpha1",
        minor: 0,
        digest: crate::digests::SKILLS,
        package: include_bytes!("../packages/skills.v1alpha1.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `read`.
        pub const READ: u32 = 1;
    }

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `skills`.
        pub const SKILLS: u32 = 1;
    }
}

/// The kind `speaker`: where a brain makes sound.
pub mod speaker {
    pub use crate::generated::adam::speaker::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/speaker/v1alpha2",
        minor: 0,
        digest: crate::digests::SPEAKER,
        package: include_bytes!("../packages/speaker.v1alpha2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `play`.
        pub const PLAY: u32 = 1;
    }
}

/// The kind `text`: a conversation with whoever is at the host.
pub mod text {
    pub use crate::generated::adam::text::v1beta2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/text/v1beta2",
        minor: 0,
        digest: crate::digests::TEXT,
        package: include_bytes!("../packages/text.v1beta2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `say`.
        pub const SAY: u32 = 1;
    }
}

/// The kind `tools`: one tool server.
pub mod tools {
    pub use crate::generated::adam::tools::v1alpha2::*;

    /// The kind.
    pub const KIND: crate::Common = crate::Common {
        name: "adam.garam.sh/tools/v1alpha2",
        minor: 0,
        digest: crate::digests::TOOLS,
        package: include_bytes!("../packages/tools.v1alpha2.binpb"),
    };

    /// Numbers of the action types (`Act.type`).
    pub mod action {
        /// The action `call`.
        pub const CALL: u32 = 1;
    }

    /// Numbers of the streams (`Event.stream`).
    pub mod stream {
        /// The stream `tools`.
        pub const TOOLS: u32 = 1;
    }
}

/// Each common kind.
pub const ALL: [Common; 10] = [
    command::KIND,
    files::KIND,
    keyboard::KIND,
    microphone::KIND,
    monitor::KIND,
    pointer::KIND,
    skills::KIND,
    speaker::KIND,
    text::KIND,
    tools::KIND,
];
