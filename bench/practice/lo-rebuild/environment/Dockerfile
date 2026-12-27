FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/samber/lo.git 9996d8ff5bfce14fb6e906ba3dc710b0ee58a415 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
COPY stub.go.txt /tmp/stub/main.go
RUN cd /tmp/stub && go run main.go /app slice.go map.go find.go intersect.go string.go tuples.go \
    && cd /app && go run golang.org/x/tools/cmd/goimports@v0.54.0 -w slice.go map.go find.go intersect.go string.go tuples.go \
    && rm -rf /tmp/stub && find . -name '*_test.go' -delete \
    && go clean -cache && go build ./...
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
