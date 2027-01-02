//! Makes the Rust types of the common kinds from the .proto files in `contract/proto/`, and what a part
//! says of each package in `packages/`.

use std::error::Error;
use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

use prost::Message;
use sha2::{Digest, Sha256};

const KINDS: [(&str, &str); 10] = [
    ("command", "v1beta2"),
    ("files", "v1beta2"),
    ("keyboard", "v1alpha2"),
    ("microphone", "v1alpha2"),
    ("monitor", "v1alpha2"),
    ("pointer", "v1alpha2"),
    ("skills", "v1alpha1"),
    ("speaker", "v1alpha2"),
    ("text", "v1beta2"),
    ("tools", "v1alpha2"),
];

fn main() -> Result<(), Box<dyn Error>> {
    let folder = env::var("CARGO_MANIFEST_DIR")?;
    let root = Path::new(&folder).join("../proto");
    let packages = Path::new(&folder).join("packages");
    let files: Vec<String> = KINDS
        .iter()
        .map(|(kind, version)| format!("adam/{kind}/{version}/{kind}.proto"))
        .collect();
    for file in &files {
        println!("cargo::rerun-if-changed={}", root.join(file).display());
    }

    let set = protox::compile(&files, [&root])?;
    let mut set = prost_types::FileDescriptorSet::decode(set.encode_to_vec().as_slice())?;
    // What the options of a kind are is of adam-link.
    set.file
        .retain(|file| file.package() != "adam.kind.v1beta2");
    for file in &mut set.file {
        file.dependency
            .retain(|name| !name.starts_with("adam/kind/"));
    }
    prost_build::Config::new()
        .btree_map(["."])
        .include_file("kinds.rs")
        .compile_fds(set)?;

    let mut said = String::new();
    for (kind, version) in KINDS {
        let path = packages.join(format!("{kind}.{version}.binpb"));
        println!("cargo::rerun-if-changed={}", path.display());
        let sha = Sha256::digest(fs::read(&path)?);
        let mut first = [0; 8];
        first.copy_from_slice(&sha[..8]);
        writeln!(
            said,
            "pub(crate) const {}: u64 = {:#018x};",
            kind.to_uppercase(),
            u64::from_le_bytes(first)
        )?;
    }
    fs::write(Path::new(&env::var("OUT_DIR")?).join("digests.rs"), said)?;
    Ok(())
}
