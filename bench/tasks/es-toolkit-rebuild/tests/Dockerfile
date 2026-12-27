FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /tmp/source && cd /tmp/source \
    && git fetch -q --depth 1 https://github.com/toss/es-toolkit.git 9d203686745f5f6af66c92824633a68c9993434e \
    && git checkout -q FETCH_HEAD && rm -rf .git
COPY prune.cjs.txt /tmp/prune.cjs
RUN node /tmp/prune.cjs /tmp/source/packages/es-toolkit /tmp/pruned
WORKDIR /hidden
RUN cd /tmp/pruned && find src -name '*.spec.ts' -exec cp --parents {} /hidden \;
COPY package.json.txt package.json
COPY package-lock.json.txt package-lock.json
COPY vitest.config.mts.txt vitest.config.mts
COPY tsconfig.json.txt tsconfig.json
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY mark.cjs.txt /tools/mark.cjs
COPY stubbed.txt /tools/stubbed.txt
RUN cd /tmp/pruned && find src -name '*.ts' | LC_ALL=C sort > /tools/original.txt \
    && rm -rf /tmp/*
WORKDIR /app
COPY test.sh /tests/test.sh
