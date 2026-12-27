//! The core of a body. It knows no kind, no brain and no connection by name. So far its journal,
//! which is what it keeps on the disk and what may be sent once it is there, and the devices of a
//! run, against which each action is checked.

pub mod devices;
pub mod journal;
pub mod key;
pub mod stop;
