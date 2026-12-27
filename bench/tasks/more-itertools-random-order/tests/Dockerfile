FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir pytest==9.2.0
RUN git init -q /tmp/fix && cd /tmp/fix \
    && git fetch -q --depth 1 https://github.com/more-itertools/more-itertools.git b8fe92096c4693ed0b134be7de88e00efed131f7 \
    && git checkout -q FETCH_HEAD && rm -rf .git \
    && sed -i '/^>>>>>>> e5b442a/d' tests/test_more.py \
    && mkdir /hidden && cp -a tests pyproject.toml /hidden/ \
    && rm -rf /tmp/fix
RUN git init -q /app && cd /app \
    && git fetch -q --depth 1 https://github.com/more-itertools/more-itertools.git 3e87c08ac878f4bb79349d38ac69ba75c45dc5bf \
    && git checkout -q FETCH_HEAD && rm -rf .git
WORKDIR /app
RUN pip install --no-cache-dir -e .
COPY test.sh /tests/test.sh
COPY test_task_extra.py /hidden/tests/test_task_extra.py
