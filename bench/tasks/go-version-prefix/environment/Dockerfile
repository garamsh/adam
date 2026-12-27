FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/hashicorp/go-version.git 25c683be0f3830787e522175e0309e14de37ef7b \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
