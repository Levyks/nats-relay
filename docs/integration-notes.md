# To do once all slices are merged

- `Page::Stream` gets a tab in its address; remove the thread-local in `pages/streams.rs`.
- Lists that stop at a limit say so in the contract (`StreamList`, `ConsumerList`, 10,000).
- `payload.rs`, `read.rs`, `encode.rs`: the decode slice's versions win.
- "Open in Message lab" from a stored message.
- Every list that grows by pages drops repeated keys: a sagui `list` panics on them.
- Look at every page in a window and a browser: dark, Portuguese, dialogs.

# Problems found in sagui

- `text_block` with `.wrap()` loses the indentation at the start of a line (seen in a headless picture).
- `Router::replace` builds the page anew, so an address cannot follow a selection within a page.
- `list` ends the program when two rows have the same key.
