//! Makes the Rust types of the forms in `forms/`.

use std::env;
use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("forms");
    println!("cargo::rerun-if-changed={}", root.display());
    let set = protox::compile(["command.proto", "files.proto"], [&root])?;
    prost_build::Config::new()
        .bytes(["."])
        .include_file("forms.rs")
        .compile_fds(set)?;
    Ok(())
}
