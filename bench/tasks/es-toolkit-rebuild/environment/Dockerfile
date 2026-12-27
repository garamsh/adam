FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /tmp/source && cd /tmp/source \
    && git fetch -q --depth 1 https://github.com/toss/es-toolkit.git 9d203686745f5f6af66c92824633a68c9993434e \
    && git checkout -q FETCH_HEAD && rm -rf .git
COPY prune.cjs.txt /tmp/prune.cjs
RUN node /tmp/prune.cjs /tmp/source/packages/es-toolkit /tmp/pruned
RUN mv /tmp/pruned /app && cp /tmp/source/LICENSE /app/
WORKDIR /app
COPY package.json.txt package.json
COPY package-lock.json.txt package-lock.json
COPY vitest.config.mts.txt vitest.config.mts
COPY tsconfig.json.txt tsconfig.json
COPY mark.cjs.txt /tmp/mark.cjs
COPY stubbed.txt /tmp/stubbed.txt
RUN npm ci --ignore-scripts --no-audit --no-fund \
    && TYPESCRIPT=/app/node_modules/typescript xargs node /tmp/mark.cjs stub < /tmp/stubbed.txt \
    && rm -rf /tmp/* && echo node_modules > .gitignore
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
