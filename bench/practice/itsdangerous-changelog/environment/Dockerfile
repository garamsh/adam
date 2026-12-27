FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/pallets/itsdangerous.git 672971d66a2ef9f85151e53283113f33d642dabd \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN python -c "import re,pathlib; p=pathlib.Path('CHANGES.rst'); t=p.read_text(); n=re.sub(r'(?ms)^Version 2\.2\.0\n.*?(?=^Version 2\.1\.2\n)', '', t); assert n != t; p.write_text(n)"
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start \
    && cp -a /app /pristine
