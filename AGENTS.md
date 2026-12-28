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

### Look at what you built

Use the sagui inspector after every change of a screen, not only at the end. It says in words what a picture hides: text that is cut off, controls that are covered or out of reach, missing names, low contrast, each with its line of code.

1. Start a debug build with a data folder of its own, so that nobody's real clusters are touched. This opens a window: ask first.

   ```
   RELAY_DATA=target/look sagui-inspect run -- cargo run -p relay-desktop --features inspect
   ```

2. Go to the page and walk through what changed: `sagui-inspect click "Audit log"`, `fill`, `press`. `sagui-inspect tree` shows what is there. The names are in the language of the system, until another is chosen.
3. `sagui-inspect problems`, at the usual size and after `sagui-inspect resize 400x640`, also with a dialog open. What an open popup covers is no problem.
4. Read the `tree` as well. It shows wrong words that no check finds.

If you can use MCP, `sagui-inspect mcp` offers the same as tools: `look`, `act`, `problems`, `picture`, `window`. Pictures need `--features inspect,sagui/sw`. If the program is missing, `cargo install sagui-inspector` installs it; ask before you do.

The desktop has no users, groups or tokens. Look at those with tests that save pictures, such as `pictures` in `crates/relay-ui/tests/audit.rs`. Test every page at 1280 and 420 wide, with `expect_no_overflow` and `assert_accessible`.

Something missing or broken in sagui: do not work around it silently and do not change sagui. Write it in your report with a small example.

## Building

- `cargo check -p <crate>`, `cargo test -p <crate>`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`.
- A changed migration: add `V2__name.sql` in `crates/relay-backend/migrations`, never edit one that is on `main`, then run `queria generate` in `crates/relay-backend` (`cargo install queria-cli --features sqlite`).
- Tests that need a server run only when `RELAY_TEST_NATS_SERVER` holds the path of a `nats-server` program, which they start themselves on a free port with a temporary folder. Without it they say so and pass.
- `crates/relay-server/tests/lldap/run.sh` tries LDAP against LLDAP in Docker.
- Do not open windows on the desktop of the user, download programs or push without being asked.
- `docker build -t nats-relay .` builds the image. The website is in `site/`: `python site/build.py` writes it to `site/out`, and a push to `main` publishes it.
- A pushed tag such as `v0.1.0` builds the programs for download and makes a draft of a release (`.github/workflows/release.yml`). Publishing the draft puts the same programs on Docker Hub (`image.yml`). The version is in `Cargo.toml`.
