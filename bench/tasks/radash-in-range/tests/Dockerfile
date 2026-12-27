FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN npm install -g yarn@1.22.22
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
