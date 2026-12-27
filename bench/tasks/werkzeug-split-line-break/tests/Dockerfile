FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
RUN pip install --no-cache-dir ephemeral-port-reserve==1.1.4
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/pallets/werkzeug.git 77bde3337286c405280bef1870442be7f235393c \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a tests pyproject.toml /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/pallets/werkzeug.git 5dceab4c2a39c0a84320ac01a79c005456a0d601 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pip install --no-cache-dir -e .
COPY test.sh /tests/test.sh
