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
    && git fetch -q --depth 1 https://github.com/camino-rs/camino.git 86ed28351d83fa7ef8287bcd5af36b8a4f073c0c \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY Cargo.lock.txt Cargo.lock
COPY --from=tool /tool/target/release/mark /tmp/mark
RUN /tmp/mark stub src/lib.rs && rm /tmp/mark
RUN cargo test --no-run --tests --features serde1 \
    && test -z "$(find /usr/local/cargo/registry/src -maxdepth 2 -name 'camino-*')"
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
