FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/more-itertools/more-itertools.git dee080e17b6f9130c3e381f49578caa258e08a36 \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
COPY mark.py.txt /tmp/mark.py
RUN python -I /tmp/mark.py stub more_itertools/more.py && rm /tmp/mark.py
RUN git init -q && git add -A \
    && git -c user.name=task -c user.email=task@example.invalid commit -qm start
