FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
ENV GOFLAGS=-count=1
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/spf13/cobra.git c81c46a015b48d9f79c73cc6f528f90eaabb0c7e \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN grep -rIohwE '\w*ShellCompDirective\w+|\w+ShellCompDirective\w*' . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | LC_ALL=C sort -u > /hidden.names && mkdir -p /hidden \
    && find . \( -name '*_test.go' -o -name go.mod -o -name go.sum -o -path '*/testdata/*' \) -type f -exec cp --parents {} /hidden \; \
    && (cd /hidden && grep -rIlw ShellCompDirective . --exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.pytest_cache --exclude-dir=.mypy_cache --exclude-dir=.ruff_cache --exclude-dir=__pycache__ --exclude-dir='*.egg-info' --exclude='CHANGE*' | xargs sed -i 's/\bShellCompDirective\b/ShellCompletionDirective/g')
RUN go mod download && go test -run XXX ./... \
    && find /app -mindepth 1 -delete
COPY test.sh /tests/test.sh
