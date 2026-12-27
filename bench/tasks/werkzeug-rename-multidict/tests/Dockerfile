FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
RUN pip install --no-cache-dir ephemeral-port-reserve==1.1.4
RUN pip install --no-cache-dir pytest-xprocess==1.0.2
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/pallets/werkzeug.git 564397967adee74f4212d7bbab83da47ce0bb190 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN grep -rIohwE '\w*MultiDict\w+|\w+MultiDict\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | LC_ALL=C sort -u > /hidden.names && mkdir -p /hidden \
    && cp -a tests pyproject.toml /hidden/ \
    && (cd /hidden && grep -rIlw MultiDict . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bMultiDict\b/MultiValueDict/g')
RUN pip install --no-cache-dir -e . \
    && find /app -mindepth 1 -delete
COPY test.sh /tests/test.sh
