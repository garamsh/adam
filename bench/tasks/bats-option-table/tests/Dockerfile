FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /pristine && cd /pristine \
    && git fetch -q --depth 1 https://github.com/bats-core/bats-core.git 76427d91811320feb57b36edb6107ef6791af692 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY check.py test.sh /tests/
