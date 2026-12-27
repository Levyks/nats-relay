//! Reads the body of a message by the schemas and profiles of its cluster. Every
//! area that shows a body goes through here.

use crate::Backend;
use relay_api::ClusterId;
use relay_api::messages::Payload;
use relay_decode::payload;

/// Quick enough for every row of a live list: nothing is read from the database
/// once the cluster's rules are compiled.
pub(crate) async fn read_payload(
    backend: &Backend,
    cluster: ClusterId,
    subject: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Payload {
    // Without its rules a body is still shown, read by its bytes.
    let compiled = backend.compiled(cluster).await.unwrap_or_default();
    payload::read_message(
        &compiled.schemas,
        &compiled.profiles,
        subject,
        headers,
        body,
    )
}

/// One line of a body, and its format or type.
pub(crate) fn preview(payload: &Payload) -> (String, String) {
    payload::preview(payload)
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
