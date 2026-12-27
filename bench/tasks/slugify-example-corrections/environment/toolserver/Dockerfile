FROM python:3.14-slim-trixie@sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0
RUN pip install --no-cache-dir mcp==2.4.1
WORKDIR /srv
COPY server.py desk.py ./
CMD ["python", "server.py"]
