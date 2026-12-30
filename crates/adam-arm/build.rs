//! Makes the Rust types and the package of the arm's own kind from `proto/`.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::{env, fs};

use prost::Message;

const KIND: &str = "maker/arm/v1alpha1/arm.proto";

fn main() -> Result<(), Box<dyn Error>> {
    let here = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let roots = [here.join("proto"), here.join("../../proto")];
    for root in &roots {
        println!("cargo::rerun-if-changed={}", root.display());
    }
    let mut compiler = protox::Compiler::new(&roots)?;
    compiler.include_imports(true).open_files([KIND])?;

    let out = PathBuf::from(env::var("OUT_DIR")?);
    // Encoded by protox itself, since prost's types drop the options of the kind.
    fs::write(out.join("arm.binpb"), compiler.encode_file_descriptor_set())?;

    let mut set = prost_types::FileDescriptorSet::decode(
        compiler.file_descriptor_set().encode_to_vec().as_slice(),
    )?;
    // Its only import holds the options.
    set.file.retain(|file| file.name() == KIND);
    generate(set, &out)
}

fn generate(set: prost_types::FileDescriptorSet, out: &Path) -> Result<(), Box<dyn Error>> {
    prost_build::Config::new()
        .out_dir(out)
        .include_file("arm.rs")
        .compile_fds(set)?;
    Ok(())
}
