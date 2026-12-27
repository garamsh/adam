FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/dtolnay/semver.git 9e60e4c214ce1d6df47e0db031eb5bf9453789d4 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN cargo test --no-run && cp Cargo.toml Cargo.lock /hidden/
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
