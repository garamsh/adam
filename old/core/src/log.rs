//! What the program tells whoever reads its log, which is its standard error.

use std::fmt::Arguments;
use std::io::Write;

/// Writes one line to the log, or loses it. `eprintln!` ends the program when the log takes no more,
/// as on a full disk.
pub fn line(text: Arguments<'_>) {
    let _ = std::io::stderr().write_all(format!("{text}\n").as_bytes());
}
