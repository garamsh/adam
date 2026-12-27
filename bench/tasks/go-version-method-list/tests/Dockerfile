FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /pristine && cd /pristine \
    && git fetch -q --depth 1 https://github.com/hashicorp/go-version.git 5ca63ba49818bf0b8776df7976f57420f3ac169b \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY check.py test.sh /tests/
