//! Makes the package of a kind as a maker would: the kind's own files, without the rules and without google's.

use protox::file::{
    ChainFileResolver, File, FileResolver, GoogleFileResolver, IncludeFileResolver,
};

struct One<'a>(&'a str);

impl FileResolver for One<'_> {
    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        match name {
            "one.proto" => File::from_source(name, self.0),
            _ => Err(protox::Error::file_not_found(name)),
        }
    }
}

/// The package of the kind that this source is.
pub fn package(source: &str) -> Result<Vec<u8>, protox::Error> {
    let contracts = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/proto");
    let mut resolver = ChainFileResolver::new();
    resolver.add(GoogleFileResolver::new());
    resolver.add(IncludeFileResolver::new(contracts.into()));
    resolver.add(One(Box::leak(source.to_owned().into_boxed_str())));
    let mut compiler = protox::Compiler::with_file_resolver(resolver);
    compiler.include_imports(false).open_file("one.proto")?;
    Ok(compiler.encode_file_descriptor_set())
}

/// The kind `never.seen/limb/v1`.
pub fn limb() -> Vec<u8> {
    package(include_str!("../never_seen/limb.proto")).unwrap()
}

/// Every kind of these tests.
#[allow(dead_code, reason = "not every test has parts of other kinds")]
pub fn all() -> Vec<Vec<u8>> {
    let sources = [
        include_str!("../never_seen/hose.proto"),
        include_str!("../never_seen/limb.proto"),
        include_str!("../never_seen/where.proto"),
        include_str!("../never_seen/wish.proto"),
    ];
    sources.map(|source| package(source).unwrap()).into()
}
