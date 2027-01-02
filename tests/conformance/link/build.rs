//! Makes the package of the kind of the suite as a maker would: its own file, without the rules of a kind and
//! without google's.

use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let own = Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("proto");
    let contracts = own.join("../../../../contract/proto");
    let file = "never_seen/lamp.proto";
    println!("cargo::rerun-if-changed={}", own.join(file).display());
    let mut compiler = protox::Compiler::new([&own, &contracts])?;
    compiler.include_imports(false).open_file(file)?;
    let out = Path::new(&std::env::var("OUT_DIR")?).join("lamp.binpb");
    std::fs::write(out, compiler.encode_file_descriptor_set())?;
    Ok(())
}
