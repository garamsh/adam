FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/hashicorp/go-version.git 5ca63ba49818bf0b8776df7976f57420f3ac169b \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
