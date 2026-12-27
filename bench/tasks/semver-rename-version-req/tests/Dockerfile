FROM rust:1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_DIR=/target
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/dtolnay/semver.git 9e60e4c214ce1d6df47e0db031eb5bf9453789d4 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN grep -rIohwE '\w*VersionReq\w+|\w+VersionReq\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | LC_ALL=C sort -u > /hidden.names && mkdir -p /hidden \
    && cp -a tests build.rs /hidden/ \
    && (cd /hidden && grep -rIlw VersionReq . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bVersionReq\b/VersionRequirement/g')
RUN cargo test --no-run && cp Cargo.toml Cargo.lock /hidden/ \
    && find /app -mindepth 1 -delete
COPY test.sh /tests/test.sh
