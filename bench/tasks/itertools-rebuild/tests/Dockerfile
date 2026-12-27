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
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/rust-itertools/itertools.git c758aa19563c5e13cdd11ab0230b7379d6574dc6 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a --parents tests Cargo.toml /hidden/ \
    && rm -rf /tmp/fix
COPY Cargo.toml.txt /hidden/Cargo.toml
COPY Cargo.lock.txt /hidden/Cargo.lock
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/rust-itertools/itertools.git c758aa19563c5e13cdd11ab0230b7379d6574dc6 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN rm -rf benches
RUN cp /hidden/Cargo.toml /hidden/Cargo.lock . && cargo test --no-run --tests
COPY --from=tool /tool/target/release/mark /usr/local/bin/mark
RUN mkdir /tools
RUN find src -name '*.rs' | LC_ALL=C sort > /tools/original.txt
COPY test.sh /tests/test.sh
