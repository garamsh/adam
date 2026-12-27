FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN npm install -g pnpm@12.30.1
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/unjs/h3.git 238aa8ae9ec53ed0a70d37df9f0e525daaf62b1e \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a test package.json tsconfig.json vitest.config.mjs /hidden/ && grep -rlw HTTPError /hidden/test | xargs sed -i 's/\bHTTPError\b/HTTPFault/g' \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/unjs/h3.git 238aa8ae9ec53ed0a70d37df9f0e525daaf62b1e \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pnpm install --frozen-lockfile && mv node_modules /hidden/node_modules
COPY test.sh /tests/test.sh
