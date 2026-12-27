# To do before a first release

- Not tried: `.creds`, JetStream domains, servers before 2.15, leaf nodes, `docker build`, Safari.
- Not tried in a browser: the notice after the live socket was lost and came back, local times and the time zone of the charts, saving language and theme, and the pages behind a reverse proxy.
- Questions for the author:
  - Switching a tab of a stream by hand does not change the address: with `Router::replace` the page would be built again. Should it anyway?
  - "Open in Message lab" brings plain text as base64, as only JSON comes as text. Should text come as text?
  - A watched key-value bucket is read again after an interruption, without a notice.
  - The language and theme chosen on the sign-in page stay on that page. Should they go with the sign-in?

# Problems found in sagui

- `text_block` with `.wrap()` loses the indentation at the start of a line (seen in a headless picture).
- `Router::replace` builds the page anew, so an address cannot follow a selection within a page.
- `list` ends the program when two rows have the same key.
- A lazy `tree` cannot run a future from its load callback.
- A checkbox label does not wrap, and `expect_no_overflow` does not see that it is cut.
- A hidden `show` in a `wrap_panel` still takes its gap.
- The web host sets a `style` attribute on its hidden field, so a page needs `style-src 'unsafe-inline'`.
- No local time zone in `sagui`: Relay uses `jiff`. `line_chart` takes one `utc_offset` for the whole axis, so a range across a change of daylight saving time is an hour off on one side.
- `load` and `task` turn an error into its `Display` text, so an application cannot translate an error where it is shown. Relay translates the text before it gets there.
