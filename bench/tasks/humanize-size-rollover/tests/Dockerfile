FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
RUN pip install --no-cache-dir freezegun==1.5.5
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/python-humanize/humanize.git 823ad6096e1e5ba82ea876ce761fc2efebd76157 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a tests pyproject.toml /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/python-humanize/humanize.git 7574e0cc377d80db0d2756fc2c5e0b8799a6f8b4 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
ENV SETUPTOOLS_SCM_PRETEND_VERSION=4.0.0
RUN pip install --no-cache-dir -e .
COPY test.sh /tests/test.sh
