FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/samber/lo.git 9996d8ff5bfce14fb6e906ba3dc710b0ee58a415 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && find . \( -name '*_test.go' -o -name go.mod -o -name go.sum -o -path '*/testdata/*' \) -type f -exec cp --parents {} /hidden \; && rm /hidden/retry_test.go /hidden/channel_test.go /hidden/concurrency_test.go /hidden/time_test.go \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/samber/lo.git 9996d8ff5bfce14fb6e906ba3dc710b0ee58a415 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
COPY test.sh /tests/test.sh
COPY mark.go.txt /tools/mark.go
RUN find . -name '*.go' ! -name '*_test.go' | LC_ALL=C sort > /tools/original.txt
