# Relay

A console for [NATS](https://nats.io): clusters, streams, consumers, messages and keys, on the desktop and in the browser. In development.

## The web console

```sh
cargo xtask web                      # builds the screens into dist/web
cargo run --release -p relay-server  # serves them on http://127.0.0.1:8480
```

A release build of the server holds the files; build it after `cargo xtask web`.

The first start makes the user `admin`, with the password of `RELAY_ADMIN_PASSWORD` or else a random one that is written to the log once. To sign in over plain HTTP set `RELAY_INSECURE_COOKIES=1`; behind a proxy with TLS set `RELAY_PUBLIC_URL` instead. `relay-server --help` lists the settings, and the `Dockerfile` says how to build an image.

### Behind a reverse proxy

```sh
RELAY_PUBLIC_URL=https://relay.example.com   # the address people type
RELAY_TRUSTED_PROXIES=127.0.0.1,10.0.0.0/8   # who is believed about the caller
```

`RELAY_PUBLIC_URL` is what the `Origin` of a request has to name. Without `RELAY_TRUSTED_PROXIES` every caller has the address of the proxy, so all of them share the limit on password guesses and the audit log names the proxy. With it, and only for a connection that comes from a listed address or network, the client is the rightmost address of `X-Forwarded-For` that is not itself listed. List your proxies and nothing wider: whoever connects from a listed address can claim any client address. The proxy has to append to the header, as nginx does with:

```nginx
location / {
    proxy_pass http://127.0.0.1:8480;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
}
```
