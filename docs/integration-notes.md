# To do before a first release

- Not tried: `.creds`, JetStream domains, servers before 2.15, leaf nodes, `docker build`, Safari.
- Not tried in a browser: the notice after the live socket was lost and came back, and the pages behind a reverse proxy.
- Question for the author: a watched key-value bucket is read again after an interruption, without a notice.

# Problems found in sagui

Checked with sagui 0.6.0 at `384ee2f5`. What was found before and is not here is fixed there.

- `line_chart` takes one `utc_offset` for the whole axis, so a range across a change of daylight saving time is an hour off on one side.
- `load` and `task` turn an error into its `Display` text, so an application cannot translate an error where it is shown. Relay translates the text before it gets there.
