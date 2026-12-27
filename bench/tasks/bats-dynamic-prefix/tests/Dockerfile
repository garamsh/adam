FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/bats-core/bats-core.git b59fcf59b41fa397df12d51267128573a95e9360 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden /app \
    && cp test/fixtures/bats/dynamic_test_registration_prefix.bats /hidden/registration.bats \
    && rm -rf /tmp/fix
WORKDIR /app
COPY test.sh /tests/test.sh
