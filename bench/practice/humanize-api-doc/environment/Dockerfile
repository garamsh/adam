FROM golang:1.26-trixie@sha256:b2c8c53becd3d01a624909c470eb30447fd04bbdd6785b24dfc6ec9842f73045
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/dustin/go-humanize.git 40bf541cde2525d6f62c860877790fbe918b67e1 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY API.md /app/API.md
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start \
    && cp -a /app /pristine
