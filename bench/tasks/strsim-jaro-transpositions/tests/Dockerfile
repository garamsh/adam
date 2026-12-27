FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/dguo/strsim-rs.git 5b512dce33d186f4fbe7ed3fa7a5dc7e33d73823 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && mkdir -p /hidden/tests \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/dguo/strsim-rs.git cd2e7b3bddceb17bcac0fe319f6fd325107be7ce \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cargo test  --no-run && cp Cargo.toml Cargo.lock /hidden/
COPY test.sh /tests/test.sh
COPY extra_jaro.rs /hidden/tests/extra_jaro.rs
