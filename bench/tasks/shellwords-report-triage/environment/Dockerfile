FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y --no-install-recommends python3 \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/mattn/go-shellwords.git 06c009d56a3a6f2f8ffc88c85776e80cf76bf006 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start \
    && cp -a /app /pristine
