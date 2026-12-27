FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN npm install -g pnpm@10.33.0
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/unjs/citty.git f40f1a25dbf269aa827543ae1a958046a98d65a8 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a test package.json tsconfig.json /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/unjs/citty.git 033daea3c9fb9c1efebf95e95ce694ed8b0ab924 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pnpm install --frozen-lockfile && mv node_modules /hidden/node_modules
COPY test.sh /tests/test.sh
