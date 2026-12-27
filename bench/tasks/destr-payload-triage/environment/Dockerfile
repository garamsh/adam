FROM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/unjs/destr.git 541b6f9aeada9fc30de9c5a7e086dbfc1c6fcdc7 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start \
    && cp -a /app /pristine
