FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/un33k/python-slugify.git e3e762f95b178d13a06c711f0241d9558f23f09e \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pip install --no-cache-dir -e .
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start \
    && cp -a /app /pristine
