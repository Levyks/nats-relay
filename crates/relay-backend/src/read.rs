//! Reads a message body as well as it can be read without knowing its type.
//!
//! The decode slice replaces the inside of [`read_payload`] with Protobuf support;
//! the signature stays.

use crate::Backend;
use relay_api::messages::{Payload, Reading};
use relay_api::{Blob, ClusterId};

/// How much of a body goes into a line of a list.
const LINE: usize = 160;

pub(crate) async fn read_payload(
    backend: &Backend,
    cluster: ClusterId,
    subject: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Payload {
    let _ = (backend, cluster, subject, headers);
    plain(body)
}

/// Empty, JSON, text or binary.
fn plain(body: &[u8]) -> Payload {
    let read = if body.is_empty() {
        Reading::Empty
    } else {
        match std::str::from_utf8(body) {
            Ok(text) if is_json(text) => Reading::Json {
                text: cut(indent(text)),
            },
            Ok(text) if !text.chars().any(is_odd) => Reading::Text {
                text: cut(text.to_owned()),
            },
            _ => Reading::Binary,
        }
    };
    Payload {
        size: body.len() as u64,
        bytes: Blob(body[..body.len().min(Payload::SHOWN)].to_vec()),
        read,
        steps: Vec::new(),
    }
}

/// A line of the body, and what it was read as.
pub(crate) fn preview(payload: &Payload) -> (String, String) {
    let (text, format) = match &payload.read {
        Reading::Empty => ("", "Empty"),
        Reading::Json { text } => (text.as_str(), "JSON"),
        Reading::Text { text } => {
            // JSON of which only the beginning is here no longer parses.
            let json = payload.is_cut() && text.trim_start().starts_with(['{', '[']);
            (text.as_str(), if json { "JSON" } else { "Text" })
        }
        Reading::Protobuf {
            type_name,
            messages,
            ..
        } => (
            messages.first().map_or("", String::as_str),
            type_name.as_str(),
        ),
        Reading::Binary => ("", "Binary"),
        Reading::Failed { error, .. } => (error.as_str(), "Failed"),
    };
    (one_line(text), format.to_owned())
}

fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = count > 0;
            continue;
        }
        if count >= LINE {
            line.push('\u{2026}');
            break;
        }
        if space {
            line.push(' ');
            count += 1;
            space = false;
        }
        line.push(c);
        count += 1;
    }
    line
}

fn is_odd(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\r' | '\t')
}

fn is_json(text: &str) -> bool {
    let start = text.trim_start();
    (start.starts_with('{') || start.starts_with('['))
        && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

fn cut(mut text: String) -> String {
    if text.len() > Payload::SHOWN {
        let mut end = Payload::SHOWN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

/// Indents valid JSON without reading it into values, so that the order of the fields
/// and the digits of the numbers stay as they were sent.
pub(crate) fn indent(json: &str) -> String {
    let mut out = String::with_capacity(json.len() * 3 / 2);
    let mut depth = 0usize;
    let mut chars = json.chars().peekable();
    fn line(out: &mut String, depth: usize) {
        out.push('\n');
        // A body of nothing but brackets must not grow without end.
        for _ in 0..depth.min(64) {
            out.push_str("  ");
        }
    }
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                match chars.peek() {
                    Some('}' | ']') => out.extend(chars.next()),
                    _ => {
                        depth += 1;
                        line(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
        if out.len() > Payload::SHOWN * 2 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_indented_in_its_own_order() {
        let payload = plain(br#"{"z":1,"a":[],"big":12345678901234567890,"s":"{,\""}"#);
        let Reading::Json { text } = &payload.read else {
            panic!("{payload:?}")
        };
        assert_eq!(
            text,
            "{\n  \"z\": 1,\n  \"a\": [],\n  \"big\": 12345678901234567890,\n  \"s\": \"{,\\\"\"\n}"
        );
        assert_eq!(preview(&payload).1, "JSON");
    }

    #[test]
    fn text_bytes_and_nothing_are_told_apart() {
        assert_eq!(plain(b"").read, Reading::Empty);
        assert_eq!(preview(&plain(b"two\nlines")).0, "two lines");
        assert_eq!(plain(&[0, 1, 255]).read, Reading::Binary);
        let long = plain(&vec![b'a'; Payload::SHOWN + 5]);
        assert!(long.is_cut());
    }
}
