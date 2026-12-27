FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN npm install -g pnpm@10.33.2
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/unjs/ufo.git eb29945470c8629309764f026a36e7f477a9a1ff \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a test package.json tsconfig.json /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/unjs/ufo.git 5fb179d51384301ffb66b48e213863a27cadd1ff \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pnpm install --frozen-lockfile && mv node_modules /hidden/node_modules
COPY test.sh /tests/test.sh
COPY extra-base.test.ts /hidden/test/extra-base.test.ts
