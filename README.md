# Relay

A console for [NATS](https://nats.io): clusters, streams, consumers, messages and keys, in the browser and on the desktop.

**[Documentation](https://levyks.github.io/nats-relay/)** · [Docker Hub](https://hub.docker.com/r/levyks/nats-relay)

![The overview of a cluster in Relay](site/static/img/overview-light.webp)

## Try it

```sh
docker run -d --name relay -p 127.0.0.1:8480:8480 -v relay-data:/data \
  -e RELAY_INSECURE_COOKIES=1 levyks/nats-relay
docker logs relay   # shows the password of the user "admin", once
```

Open <http://localhost:8480>, sign in and add the address of a NATS server. To get a NATS server along with it, use [compose.yaml](compose.yaml): `docker compose up -d`.

`RELAY_INSECURE_COOKIES=1` allows signing in over plain HTTP and is for your own computer. For a server with HTTPS read [Run a server](https://levyks.github.io/nats-relay/server.html).

Prefer a window of its own, or a server without Docker? The [latest release](https://github.com/Levyks/nats-relay/releases/latest) has both for Windows and Linux.

## What it does

- Shows servers, connections, rates and what needs attention, such as a consumer at its ack limit.
- Searches the messages of streams without acknowledging anything, and shows JSON, text, Protobuf and hex.
- Says who would get a message on a subject.
- Manages streams, consumers and Key-Value buckets, and compares revisions of a key.
- Watches live messages, sends messages and requests, and puts remote calls back together.
- Gives users and groups [permissions](https://levyks.github.io/nats-relay/access.html) for each cluster, and keeps an audit log.
- Can have an [LDAP directory](https://levyks.github.io/nats-relay/ldap.html) check passwords.
- Answers scripts and [AI programs](https://levyks.github.io/nats-relay/mcp.html) with an access token, over HTTP and MCP. Only the server does this.

## Build it

```sh
cargo xtask web                                             # the screens, into dist/web
cargo run --release -p relay-server -- --insecure-cookies   # on http://127.0.0.1:8480
cargo run --release -p relay-desktop                        # or in a window of its own
```

This needs Rust 1.92, a C compiler and `rustup target add wasm32-unknown-unknown`. `docker build -t nats-relay .` needs only Docker. [docs/architecture.md](docs/architecture.md) explains the parts.

Relay is young: version 0.1. It is an independent project and not part of the NATS project.

Relay is under the [Apache License 2.0](LICENSE).
