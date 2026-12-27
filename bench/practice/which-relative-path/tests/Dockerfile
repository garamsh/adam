FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/harryfei/which-rs.git 48e49d554b7a7c2812644d8d4950f50e995a9ecc \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a tests Cargo.toml Cargo.lock /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/harryfei/which-rs.git 7fba0e04d0674bbe8ccf5bfb4f09b1d00925806f \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cargo test --no-run
COPY test.sh /tests/test.sh
