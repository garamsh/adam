FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/console-rs/indicatif.git e42a8031e837efa55642c410b20be83738d9f304 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a tests Cargo.toml Cargo.lock /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/console-rs/indicatif.git a876008415b7b58fa6592aa3a78ff8bd41963696 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cargo test --features in_memory --no-run
COPY test.sh /tests/test.sh
COPY extra_precision.rs /hidden/tests/extra_precision.rs
