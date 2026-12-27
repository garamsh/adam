FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/uuid-rs/uuid.git 8c198b24b1aa55948c0fa4b3433c1954be19c8c8 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && mkdir -p /hidden/tests \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/uuid-rs/uuid.git 2ea38af9f226cad4b50b560cbc18e38927a0a58d \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
# The grading puts `tests` back from here: the workspace has members inside it.
RUN cargo test --features serde --no-run && cp Cargo.toml Cargo.lock /hidden/ \
    && cp -a tests/. /hidden/tests/
COPY test.sh /tests/test.sh
COPY serde_bytes.rs /hidden/tests/serde_bytes.rs
