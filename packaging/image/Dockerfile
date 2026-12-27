# The image for a body in a cluster. `make image` builds it from the released archives, whose programs it
# holds. The base has the C library that the core links, the CA certificates and the user nonroot, and no
# shell. Moved by Dependabot.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.source="https://github.com/garamsh/adam" \
	org.opencontainers.image.description="The body for an AI, for a cluster. This is a pre-release: adam-wrapper is not in it yet, so it starts no plugin in a cluster."
ARG TARGETARCH
COPY ${TARGETARCH}/ /usr/
USER 65532:65532
ENTRYPOINT ["/usr/libexec/adam/adam-core"]
