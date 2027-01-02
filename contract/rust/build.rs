//! Makes the Rust types and a descriptor set from the .proto files in `contract/proto/`.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::{env, fs};

use prost::Message;

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../proto");
    println!("cargo::rerun-if-changed={}", root.display());

    let mut files = Vec::new();
    collect(&root, &mut files)?;
    // The Link contract has a crate of its own, adam-link, and so have the common kinds in their forms of
    // that contract, which the core cannot use.
    let elsewhere = [
        "adam/link",
        "adam/kind/v1beta2",
        "adam/command/v1beta2",
        "adam/files/v1beta2",
        "adam/keyboard/v1alpha2",
        "adam/microphone/v1alpha2",
        "adam/monitor/v1alpha2",
        "adam/pointer/v1alpha2",
        "adam/skills/v1alpha1",
        "adam/speaker/v1alpha2",
        "adam/text/v1beta2",
        "adam/tools/v1alpha2",
    ]
    .map(|folder| root.join(folder));
    files.retain(|file| !elsewhere.iter().any(|folder| file.starts_with(folder)));
    files.sort();
    let mut compiler = protox::Compiler::new([&root])?;
    compiler.include_imports(true).open_files(files)?;

    let out = PathBuf::from(env::var("OUT_DIR")?);
    // Encoded by protox itself, since prost's types drop the options of our own.
    fs::write(
        out.join("contract.binpb"),
        compiler.encode_file_descriptor_set(),
    )?;

    let set = prost_types::FileDescriptorSet::decode(
        compiler.file_descriptor_set().encode_to_vec().as_slice(),
    )?;
    tonic_prost_build::configure()
        .bytes(".")
        .include_file("contract.rs")
        .compile_fds(set)?;
    Ok(())
}

fn collect(folder: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else if path.extension().is_some_and(|e| e == "proto") {
            files.push(path);
        }
    }
    Ok(())
}
