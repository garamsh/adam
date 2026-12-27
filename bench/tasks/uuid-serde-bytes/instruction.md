The Rust project in `/app` makes and reads UUIDs. With the `serde` feature it offers modules
for `#[serde(with = ...)]` that choose how a `Uuid` is written.

Add the module `uuid::serde::bytes`: it serializes a `Uuid` as one byte string of its 16
bytes, through the serializer's `serialize_bytes`, not as an array of numbers, and reads such
a byte string back, refusing one of another length. The existing tests must still pass.
