The Rust project in `/app` reads and compares versions as Cargo does.

Rename the type `VersionReq` to `VersionRequirement`, everywhere: its declaration, every use
in the code, the tests and the benchmarks, and every mention in documentation and README.
Keep no alias under the old name. Names that only contain the old one, such as
`VersionReqVisitor`, stay as they are. Leave change logs alone. The tests must pass. Change
nothing else, and leave no new files behind.
