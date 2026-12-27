//! Reads message bodies. A simple form: the decode slice replaces it.

use crate::Backend;
use relay_api::messages::{Payload, Reading};
use relay_api::{Blob, ClusterId};

/// The longest preview, in characters.
const PREVIEW: usize = 200;

pub(crate) async fn read_payload(
    _backend: &Backend,
    _cluster: ClusterId,
    _subject: &str,
    _headers: &[(String, String)],
    body: &[u8],
) -> Payload {
    let shown = &body[..body.len().min(Payload::SHOWN)];
    let read = if shown.is_empty() {
        Reading::Empty
    } else {
        match text_of(shown, shown.len() < body.len()) {
            Some(text) => match serde_json::from_str::<serde_json::Value>(text) {
                Ok(value) if value.is_object() || value.is_array() => Reading::Json {
                    text: serde_json::to_string_pretty(&value).unwrap_or_else(|_| text.into()),
                },
                _ => Reading::Text { text: text.into() },
            },
            None => Reading::Binary,
        }
    };
    Payload {
        size: body.len() as u64,
        bytes: Blob(shown.to_vec()),
        read,
        steps: Vec::new(),
    }
}

/// The bytes as text, if they are one. A cut may go through the last character.
fn text_of(bytes: &[u8], cut: bool) -> Option<&str> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if cut && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    let control = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t');
    (!text.chars().any(control)).then_some(text)
}

/// One line of a body, and its format.
pub(crate) fn preview(payload: &Payload) -> (String, String) {
    let (text, format) = match &payload.read {
        Reading::Empty => ("", "empty"),
        Reading::Json { text } => (text.as_str(), "json"),
        Reading::Text { text } => {
            // A JSON body that was cut no longer parses.
            let json = payload.is_cut() && text.trim_start().starts_with(['{', '[']);
            (text.as_str(), if json { "json" } else { "text" })
        }
        Reading::Protobuf {
            type_name,
            messages,
            ..
        } => (
            messages.first().map_or("", String::as_str),
            type_name.as_str(),
        ),
        Reading::Binary => ("", "binary"),
        Reading::Failed { error, .. } => (error.as_str(), "failed"),
    };
    let mut line = String::new();
    let mut length = 0;
    for word in text.split_whitespace() {
        if length >= PREVIEW {
            break;
        }
        if !line.is_empty() {
            line.push(' ');
            length += 1;
        }
        for c in word.chars().take(PREVIEW.saturating_sub(length)) {
            line.push(c);
            length += 1;
        }
    }
    (line, format.to_owned())
}
