//! JSON text, indented without reading the values, so that numbers, the order of
//! keys and repeated keys stay as they came.

use serde::de::IgnoredAny;

/// Deeper documents are shown as they are: indenting them would grow with the square
/// of their size.
const DEPTH: usize = 128;

/// Whether `bytes` are one JSON document.
pub(crate) fn is_json(bytes: &[u8]) -> bool {
    serde_json::from_slice::<IgnoredAny>(bytes).is_ok()
}

/// Indents JSON text, also a beginning of it. `None` for one nested too deeply or
/// that would grow beyond `limit`.
pub(crate) fn indent(text: &str, limit: usize) -> Option<String> {
    let mut out = String::with_capacity((text.len() + text.len() / 2).min(limit));
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    // An object or array was just opened and nothing is in it yet.
    let mut opened = false;
    for c in text.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        if opened {
            opened = false;
            if !matches!(c, '}' | ']') {
                line(&mut out, depth);
            } else {
                depth = depth.saturating_sub(1);
                out.push(c);
                continue;
            }
        }
        match c {
            '{' | '[' => {
                out.push(c);
                depth += 1;
                opened = true;
                if depth > DEPTH {
                    return None;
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
            '"' => {
                in_string = true;
                out.push(c);
            }
            _ => out.push(c),
        }
        if out.len() > limit {
            return None;
        }
    }
    Some(out)
}

fn line(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_order_stay() {
        let out = indent(
            r#"{"b":1.50,"a":[123456789012345678901234567890,{}],"c":"{,:"}"#,
            1000,
        );
        assert_eq!(
            out.unwrap(),
            "{\n  \"b\": 1.50,\n  \"a\": [\n    123456789012345678901234567890,\n    {}\n  ],\n  \"c\": \"{,:\"\n}"
        );
    }

    #[test]
    fn deep_documents_are_left_alone() {
        let deep = "[".repeat(10_000) + &"]".repeat(10_000);
        assert_eq!(indent(&deep, usize::MAX), None);
    }
}
