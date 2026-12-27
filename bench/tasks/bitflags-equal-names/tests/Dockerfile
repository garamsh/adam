FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/bitflags/bitflags.git 80f21930fb20ca94ff333b2bb671889c31df3f9b \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && mkdir -p /hidden/tests \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/bitflags/bitflags.git 9196a3a860f6bc367aec3a044fbbebea18a59d01 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cargo test  --no-run && cp Cargo.toml Cargo.lock /hidden/
COPY test.sh /tests/test.sh
COPY equal_names.rs /hidden/tests/equal_names.rs
