# syntax=docker/dockerfile:1
# The web console: relay-server with the screens built in, for amd64 and arm64.
#
#   docker build -t nats-relay .
#   docker buildx build --platform linux/amd64,linux/arm64 -t nats-relay .
#
# Everything is compiled on the computer that builds. The result is one static program
# on a base that holds only certificates and an unprivileged user.

FROM --platform=$BUILDPLATFORM rust:1.98-slim-bookworm AS tools
# zig is the C compiler and linker for both processors.
RUN apt-get update && apt-get install -y --no-install-recommends python3-pip \
    && pip3 install --break-system-packages --no-cache-dir ziglang==0.15.2 cargo-zigbuild==0.25.0 \
    && rustup target add wasm32-unknown-unknown x86_64-unknown-linux-musl aarch64-unknown-linux-musl
WORKDIR /src
COPY . .

# The screens are the same for every processor, so they are built once.
FROM tools AS web
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=relay-web \
    cargo xtask web

FROM tools AS server
ARG TARGETARCH
COPY --from=web /src/dist/web dist/web
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=relay-registry-$TARGETARCH \
    --mount=type=cache,target=/src/target,id=relay-server-$TARGETARCH \
    case "$TARGETARCH" in \
        amd64) triple=x86_64-unknown-linux-musl ;; \
        arm64) triple=aarch64-unknown-linux-musl ;; \
        *) echo "no build for $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && cargo zigbuild --release --locked -p relay-server --target "$triple" \
    && mkdir -p /out/data /out/licenses \
    && cp "target/$triple/release/relay-server" /out/relay-server \
    && cp LICENSE /out/licenses/ \
    && python3 .github/licenses.py /out/licenses/THIRD-PARTY-LICENSES.txt \
        "relay-server:$triple" relay-web:wasm32-unknown-unknown

FROM gcr.io/distroless/static-debian13:nonroot
LABEL org.opencontainers.image.title="Relay" \
      org.opencontainers.image.description="A console for NATS" \
      org.opencontainers.image.url="https://levyks.github.io/nats-relay/" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/Levyks/nats-relay"
COPY --from=server /out/relay-server /relay-server
COPY --from=server /out/licenses /licenses
# A new volume takes over the owner of this folder.
COPY --from=server --chown=65532:65532 --chmod=700 /out/data /data
ENV RELAY_DATA=/data RELAY_LISTEN=0.0.0.0:8480
VOLUME /data
EXPOSE 8480
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=1s \
    CMD ["/relay-server", "health"]
ENTRYPOINT ["/relay-server"]
