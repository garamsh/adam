FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/BurntSushi/toml.git 2e90ced6a6c2f03fbb95bc29e4eb5f39cfaadaba \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && find . \( -name '*_test.go' -o -name go.mod -o -name go.sum -o -path '*/testdata/*' \) -type f -exec cp --parents {} /hidden \; \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/BurntSushi/toml.git 8685fbaa86de2fdc5e180db21f4d3b0388bbb6ce \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
COPY test.sh /tests/test.sh
COPY extra_nesting_test.go.txt /hidden/extra_nesting_test.go
