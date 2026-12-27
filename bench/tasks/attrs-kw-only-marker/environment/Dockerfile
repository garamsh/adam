FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
ENV SETUPTOOLS_SCM_PRETEND_VERSION=26.1.0
RUN pip install --no-cache-dir hypothesis==6.152.1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/python-attrs/attrs.git 71bcb936281a8649cc2fd29caa3c89bd5666af77 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pip install --no-cache-dir -e .
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
