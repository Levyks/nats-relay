//! A message body on screen, the same wherever one is shown.

use relay_api::messages::{Payload, Reading};
use sagui::prelude::*;

/// Shows a body as it was read, with its bytes and how it was read a tab away.
pub fn payload_view(payload: Payload) -> impl View {
    // The decode slice builds the real one.
    let shown = match payload.read {
        Reading::Json { text } | Reading::Text { text } => text,
        Reading::Protobuf { messages, .. } => messages.join("\n"),
        Reading::Empty => String::new(),
        Reading::Binary => format!("{} bytes", payload.size),
        Reading::Failed { error, .. } => error,
    };
    text_block(shown).monospace().wrap().selectable(true)
}
