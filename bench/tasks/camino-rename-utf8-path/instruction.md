The Rust project in `/app` offers paths that are always valid UTF-8.

Rename the type `Utf8Path` to `Utf8PathSlice`, everywhere: its declaration, every use in the
code, the tests and the examples, and every mention in documentation and README. Keep no
alias under the old name. Names that only contain the old one, such as `Utf8PathBuf`, stay as
they are. Leave change logs alone. The tests must pass. Change nothing else, and leave no new
files behind.
