# Architecture

```text
relay-desktop ──► relay-ui ◄── relay-web (wasm)
      │              │              │  HTTP and a WebSocket
      │          relay-api          ▼
      └──────► relay-backend ◄── relay-server
                     │
               relay-decode
```

| Crate | What it holds |
| --- | --- |
| `relay-api` | Every question a screen can ask, its answer and the right it needs. No logic. Compiles for the browser |
| `relay-backend` | The answers: NATS, SQLite, permissions, audit log. The same for both variants |
| `relay-decode` | Reads message bodies: formats, Protobuf, the rules of remote calls. Pure: no NATS, no database |
| `relay-ui` | All screens. Knows `relay-api` only |
| `relay-desktop` | Window, screens and backend in one process. Nobody signs in: the caller is `Caller::Local` |
| `relay-server` | Signs people in, answers over HTTP, serves the web console |
| `relay-web` | The screens in a browser, asking the server |

## A question from screen to answer

1. A screen calls `relay.call(StreamList { cluster })` inside `load` or `task`.
2. The `Transport` brings its name and JSON to `Backend::call`, directly or as `POST /api/StreamList`.
3. `relay_api::dispatch` reads it, asks the `Gate` whether this caller may, and only then runs `Handle<StreamList>`.
4. A question that changes something is written to the audit log, in `audit.rs`, with names but never contents.

To add a question: one entry in `ops!` in its area of `relay-api`, one `impl Handle` in `relay-backend/src/ops/<area>`. Nothing else knows of it. Without the `Handle` it does not compile. Change a type of the contract when a screen needs it, and say so in the report.

## Listening

`relay.listen(Listen::…, room, |batch| …)` runs while the view is there. In the backend an area writes to a `Tap`, which never waits: what a slow screen cannot take is counted and told as `Dropped`. The area ends when its future is dropped, so it holds its subscriptions in values that end with it.

## Permissions

`Caller` is made by the transport, never read from a request. `Needs` on each question says what it takes: one `Right` on the cluster in the field `cluster`, or `Admin` for the installation. A user has the rights that were given to them and to all their groups (`cluster_access`, `members`), added up in `gate.rs`. `Configure` brings all others along. What makes NATS send something, a publication or a push consumer, also takes what `messages::takes` says about its subject. A read-only cluster refuses every right that changes NATS to everybody.

Passwords are checked in `sessions.rs`: by the hash in the database, or for a user with `ldap` by the `PasswordCheck` of the transport. The directory decides nothing else.

A cluster a user has no access to is answered as one that does not exist.

An access token (`tokens`, `token_access`) makes a `Caller::Token`. It has the rights that both the token and its user have, is never an administrator, and may ask only what is in `TOKEN_QUESTIONS`. That list is also the documented API: `site/api.json` holds an example of each question and answer, the website shows it and `tests/programs.rs` compares it, so a change there is a change for other people's programs. What a token reads is written to the audit log.

The audit log has three limits of their own, for changes, for what programs read and for signing in, so that much of one pushes out nothing of another (`relay_api::audit`, `V6__audit.sql`). A new question that changes something needs a line in `audit::ACTIONS` and words in `locales/audit`; tests say so.

## Programs

`relay-server` answers a token on `/api/{question}` like a browser, but asks for no `Origin`, and on `/mcp` as tools for AI programs. `mcp/mod.rs` is the protocol, without a session, in its newest version and those with a handshake. `mcp/tools.rs` has the tools: each asks one or more of Relay's questions through `Backend::call`, so that every check holds, and `mcp/answer.rs` keeps the answers short. The desktop has neither.

## Connections

`backend.nats(cluster)` gives the shared connection, made when first needed. Never keep one longer than a question or a listener: after a change of settings the next call gets a new one. What only some servers can tell is a `Partial`, with the servers that are missing.

## Storage

SQLite through `queria-sqlite`. The migrations are the schema; `schema.rs` is generated. Calls block, so they go through `store.run(|db| …)`. Secrets of clusters are sealed by `vault.rs` with a key that is not in the database.

## Screens

- A page is a function `fn name(relay: Relay, cluster: ClusterId, …) -> impl View` in `pages/`, with its own texts in `locales/<page>/`, loaded in that file with `sagui_i18n::load!`.
- `Relay` is `Copy` and holds what screens share. `parts.rs` has the pieces that keep them alike, and `payload.rs` shows every message body.
- Every count that means something links to what it counts, by a `Route`.
- `relay.may(cluster, Right::Streams)` hides what the user could not do.
- A screen that refreshes keeps selection, scrolling and typed text.
- Tests drive a page with `testing::Fake`, which answers questions as the test says. See `tests/shell.rs`. Check each page at 1280 and 420 wide, with `expect_no_overflow` and `assert_accessible`.
