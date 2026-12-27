FROM node:16-bookworm-slim@sha256:89061680359f5d9103d24f0066e2c96a8018c24d5c4fe8eb8d59d16dd4ab64ba
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/sodiray/radash.git 70a117bf353166688f4098cd8b363d66dfff6a29 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && cp -a src package.json tsconfig.json jest.config.js /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/sodiray/radash.git 32a3de441af5c1511f6e5cf3c9e6cd56b671c4ec \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN yarn install --frozen-lockfile --ignore-scripts && mv node_modules /hidden/node_modules
COPY test.sh /tests/test.sh
