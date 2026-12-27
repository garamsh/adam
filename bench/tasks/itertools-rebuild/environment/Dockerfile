FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS tool
WORKDIR /tool
COPY mark.toml.txt Cargo.toml
COPY mark.lock.txt Cargo.lock
COPY mark.rs.txt src/main.rs
RUN cargo build --release --locked
FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/rust-itertools/itertools.git c758aa19563c5e13cdd11ab0230b7379d6574dc6 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY Cargo.toml.txt Cargo.toml
RUN rm -rf benches
COPY Cargo.lock.txt Cargo.lock
COPY --from=tool /tool/target/release/mark /tmp/mark
RUN /tmp/mark stub src/adaptors/mod.rs src/adaptors/coalesce.rs src/adaptors/map.rs src/adaptors/multi_product.rs src/combinations.rs src/combinations_with_replacement.rs src/permutations.rs src/powerset.rs src/merge_join.rs src/kmerge_impl.rs src/groupbylazy.rs src/duplicates_impl.rs src/unique_impl.rs src/pad_tail.rs src/with_position.rs src/tee.rs src/multipeek_impl.rs src/peek_nth.rs src/zip_longest.rs src/grouping_map.rs src/format.rs src/lazy_buffer.rs src/exactly_one_err.rs && rm /tmp/mark
RUN cargo test --no-run --tests \
    && test -z "$(find /usr/local/cargo/registry/src -maxdepth 2 -name 'itertools-*')"
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
