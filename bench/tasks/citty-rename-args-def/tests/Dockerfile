FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN npm install -g pnpm@10.32.1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/unjs/citty.git 6840275d97a2e759d73e1815442699c1c2596990 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN grep -rIohwE '\w*ArgsDef\w+|\w+ArgsDef\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | LC_ALL=C sort -u > /hidden.names && mkdir -p /hidden \
    && cp -a test package.json tsconfig.json /hidden/ && pnpm install --frozen-lockfile && mv node_modules /hidden/node_modules \
    && (cd /hidden && grep -rIlw ArgsDef . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bArgsDef\b/ArgumentsDef/g')
RUN pnpm install --frozen-lockfile \
    && find /app -mindepth 1 -delete
COPY test.sh /tests/test.sh
