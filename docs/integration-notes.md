# To do before a first release

- `Page::Stream` gets a tab in its address; remove the thread-local in `pages/streams.rs`.
- Lists that stop at a limit say so in the contract (`StreamList`, `ConsumerList`, 10,000).
- "Open in Message lab" from a stored and from a live message.
- Language and theme are kept: for each user on the server, for the computer on the desktop.
- Trusted proxies for the address of a client (`RELAY_TRUSTED_PROXIES`).
- Signing in, failing to and signing out are in the audit log. Only names of real operations are.
- A live listener that lost its socket for a while says so.
- Who receives a subject: NATS's own subscriptions for streams are not shown as nameless clients.
- The live page keeps the order of JSON fields.
- Times in the time zone of the user.
- A new profile for remote calls watches `_INBOX.>` unless told otherwise.
- One matcher for subjects: `relay_decode::subject` and `rules` have one each.
- Not tried: `.creds`, JetStream domains, servers before 2.15, leaf nodes, `docker build`, Safari.

# Problems found in sagui

- `text_block` with `.wrap()` loses the indentation at the start of a line (seen in a headless picture).
- `Router::replace` builds the page anew, so an address cannot follow a selection within a page.
- `list` ends the program when two rows have the same key.
- A lazy `tree` cannot run a future from its load callback.
- A checkbox label does not wrap, and `expect_no_overflow` does not see that it is cut.
- A hidden `show` in a `wrap_panel` still takes its gap.
- The web host sets a `style` attribute on its hidden field, so a page needs `style-src 'unsafe-inline'`.
- No local time zone in `sagui`.
