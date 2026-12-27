FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/go-chi/chi.git 29164f023bf9319e74d5961a21a712653bb98c83 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && find . \( -name '*_test.go' -o -name go.mod -o -name go.sum -o -path '*/testdata/*' \) -type f -exec cp --parents {} /hidden \; \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/go-chi/chi.git bc02284e9db220c644912320fe1db6bc9b4a087c \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
COPY test.sh /tests/test.sh
