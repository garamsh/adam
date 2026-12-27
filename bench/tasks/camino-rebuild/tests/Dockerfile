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
    && git fetch -q --depth 1 https://github.com/camino-rs/camino.git 86ed28351d83fa7ef8287bcd5af36b8a4f073c0c \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a --parents tests Cargo.toml build.rs src/tests.rs /hidden/ \
    && rm -rf /tmp/fix
COPY Cargo.lock.txt /hidden/Cargo.lock
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/camino-rs/camino.git 86ed28351d83fa7ef8287bcd5af36b8a4f073c0c \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cp /hidden/Cargo.toml /hidden/Cargo.lock . && cargo test --no-run --tests --features serde1
COPY --from=tool /tool/target/release/mark /usr/local/bin/mark
RUN mkdir /tools
RUN find src -name '*.rs' | LC_ALL=C sort > /tools/original.txt
COPY test.sh /tests/test.sh
