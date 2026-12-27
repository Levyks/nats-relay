# syntax=docker/dockerfile:1
# The web console: relay-server with the screens built in.
#
# sagui is used by path until it is published, so its folder is a second context:
#
#   docker build --build-context sagui=../libs/sagui/.claude/worktrees/relay-0.6 -t relay .
#   docker run -p 127.0.0.1:8480:8480 -v relay-data:/data \
#     -e RELAY_INSECURE_COOKIES=1 relay
#
# Behind a proxy with TLS, leave RELAY_INSECURE_COOKIES out and set RELAY_PUBLIC_URL.

FROM rust:1-bookworm AS build
RUN rustup target add wasm32-unknown-unknown
# Laid out so that the relative paths in Cargo.toml hold.
WORKDIR /src/libs/sagui/.claude/worktrees/relay-0.6
COPY --from=sagui Cargo.toml Cargo.lock README.md LICENSE ./
COPY --from=sagui crates crates
COPY --from=sagui trial trial
COPY --from=sagui tests tests
WORKDIR /src/relay
COPY . .
RUN cargo xtask web && cargo build --release --locked -p relay-server

FROM debian:bookworm-slim
# The certificates that clusters with TLS are checked against.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 relay \
    && install -d -o relay -g relay -m 0700 /data
COPY --from=build /src/relay/target/release/relay-server /usr/local/bin/relay-server
USER relay
ENV RELAY_DATA=/data RELAY_LISTEN=0.0.0.0:8480
VOLUME /data
EXPOSE 8480
ENTRYPOINT ["relay-server"]
