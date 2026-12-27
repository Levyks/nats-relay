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

It is built with sagui, a Rust GUI library. Do not guess its API: it is young, and what you remember is wrong. Its folder is `../libs/sagui/.claude/worktrees/relay-0.6`, **read-only for you**. Read `crates/sagui/docs/ai-agents.md` there first and then the guides it names. `trial/console` there is an earlier Relay on made-up data: take its screens as the model for look and density, and copy what is useful.

Something missing or broken in sagui: do not work around it silently and do not change sagui. Write it in your report with a small example.

## Building

- `cargo check -p <crate>`, `cargo test -p <crate>`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`.
- Other builds run on this computer: set `CARGO_BUILD_JOBS=3`.
- A changed migration: add `V2__name.sql` in `crates/relay-backend/migrations`, never edit one that is on `main`, then run `queria generate` in `crates/relay-backend` (`<main checkout>/.tools/bin/queria.exe`).
- Tests that need a server run only when `RELAY_TEST_NATS_SERVER` holds the path of a `nats-server` program, which they start themselves on a free port with a temporary folder. Without it they say so and pass.
- Do not open windows on the desktop, download programs, push, or touch other folders.
