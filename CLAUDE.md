# Relay

An open source console for NATS, as a desktop application and as a web server. Read
[docs/architecture.md](docs/architecture.md) before the first line of code.

## Rules

- **Generic.** Relay knows nothing of any company, product or private protocol. Use invented names in code, tests and texts (`orders`, `sensors.*.reading`, `shop.v1.Orders`).
- **Honest screens.** A screen tells facts from guesses, says what it could not see, and has a state for loading, empty, failed and not allowed. The unhappy path gets as much care as the happy one.
- **The backend decides.** Screens hide what would fail, but every right is checked in `gate.rs`. Secrets never leave the backend, and never reach a log or an error text.
- **Reading never changes anything.** No acknowledgements, no consumers left behind. What a subscription does to others is said on the screen.
- **Bounded.** Every list, buffer, search and wait has a limit, also with 500 million messages or 50,000 connections. Say when something was cut.
- English in code. Every text on a screen is in `locales/`, in English and Brazilian Portuguese. Do not translate NATS words (stream, consumer, subject).
- Comments say why, not what. No em dashes. No marketing.

## The user interface

It is built with sagui, a Rust GUI library. Do not guess its API: it is young, and what you remember is wrong. It is an ordinary dependency from crates.io: read `docs/ai-agents.md` in the folder of the `sagui` crate that cargo downloaded (`cargo metadata` names it), and then the guides it names.

After a change of a screen, look at the running application with `sagui-inspect` (`cargo run -p relay-desktop --features inspect`, a debug build): `problems` at a usual and at the smallest size, and one walk through what changed. What only the web has, such as users and tokens, is looked at with pictures from the tests.

Something missing or broken in sagui: do not work around it silently and do not change sagui. Write it in your report with a small example.

## Building

- `cargo check -p <crate>`, `cargo test -p <crate>`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`.
- A changed migration: add `V2__name.sql` in `crates/relay-backend/migrations`, never edit one that is on `main`, then run `queria generate` in `crates/relay-backend` (`cargo install queria-cli --features sqlite`).
- Tests that need a server run only when `RELAY_TEST_NATS_SERVER` holds the path of a `nats-server` program, which they start themselves on a free port with a temporary folder. Without it they say so and pass.
- `crates/relay-server/tests/lldap/run.sh` tries LDAP against LLDAP in Docker.
- Do not open windows on the desktop, download programs or push without being asked.
- `docker build -t nats-relay .` builds the image. The website is in `site/`: `python site/build.py` writes it to `site/out`, and a push to `main` publishes it.
- A pushed tag such as `v0.1.0` builds the programs for download and makes a draft of a release (`.github/workflows/release.yml`). The version is in `Cargo.toml`.
