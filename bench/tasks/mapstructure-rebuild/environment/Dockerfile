FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/go-viper/mapstructure.git 40853e7559e87c74d5ec73e4e91cbe39de1f0a73 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY stub.go.txt /tmp/stub/main.go
RUN cd /tmp/stub && go run main.go /app mapstructure.go decode_hooks.go errors.go \
    && cd /app && go run golang.org/x/tools/cmd/goimports@v0.54.0 -w mapstructure.go decode_hooks.go errors.go \
    && rm -rf /tmp/stub && go clean -cache
RUN go mod download && go test -run XXX ./...
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
