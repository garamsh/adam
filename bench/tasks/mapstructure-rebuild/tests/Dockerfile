FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/go-viper/mapstructure.git 40853e7559e87c74d5ec73e4e91cbe39de1f0a73 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && mkdir /hidden && find . \( -name '*_test.go' -o -name go.mod -o -name go.sum -o -path '*/testdata/*' \) -type f -exec cp --parents {} /hidden \; \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/go-viper/mapstructure.git 40853e7559e87c74d5ec73e4e91cbe39de1f0a73 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN go mod download && go test -run XXX ./...
COPY test.sh /tests/test.sh
COPY mark.go.txt /tools/mark.go
RUN find . -name '*.go' | LC_ALL=C sort > /tools/original.txt
