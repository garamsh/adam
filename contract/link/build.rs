//! Makes the Rust types of the Link contract from the .proto files in `contract/proto/`.

use std::error::Error;
use std::path::Path;

use prost::Message;

const FILES: [&str; 2] = [
    "adam/link/v1alpha1/link.proto",
    "adam/kind/v1beta2/kind.proto",
];

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("../proto");
    for file in FILES {
        println!("cargo::rerun-if-changed={}", root.join(file).display());
    }
    let set = protox::compile(FILES, [&root])?;
    let set = prost_types::FileDescriptorSet::decode(set.encode_to_vec().as_slice())?;
    let rules = set.file.iter().filter(|file| file.name() == FILES[1]);
    let rules = prost_types::FileDescriptorSet {
        file: rules.cloned().collect(),
    };
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR")?).join("kind_rules.binpb"),
        rules.encode_to_vec(),
    )?;
    prost_build::Config::new()
        .include_file("link.rs")
        .compile_fds(set)?;
    Ok(())
}
