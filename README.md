# Relay

A console for [NATS](https://nats.io): clusters, streams, consumers, messages and keys, on the desktop and in the browser. In development.

## The web console

```sh
cargo xtask web                      # builds the screens into dist/web
cargo run --release -p relay-server  # serves them on http://127.0.0.1:8480
```

A release build of the server holds the files; build it after `cargo xtask web`.

The first start makes the user `admin`, with the password of `RELAY_ADMIN_PASSWORD` or else a random one that is written to the log once. To sign in over plain HTTP set `RELAY_INSECURE_COOKIES=1`; behind a proxy with TLS set `RELAY_PUBLIC_URL` instead. `relay-server --help` lists the settings, and the `Dockerfile` says how to build an image.
