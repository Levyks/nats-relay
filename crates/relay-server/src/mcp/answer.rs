//! How tools say things: short, with units, and never too much.

use jiff::Timestamp;
use relay_api::Time;
use relay_api::messages::{Payload, Reading};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// The longest answer. More costs the program much and is seldom read well.
const ANSWER: usize = 32 * 1024;
/// The most of one body, so that its headers and the rest still fit.
const BODY: usize = 24 * 1024;
/// The first bytes of a body that is no text.
const BYTES: usize = 256;

pub(super) fn now() -> Time {
    Time(Timestamp::now().as_millisecond())
}

/// A time that is easy to read, and how long ago that was.
pub(super) fn time(at: Time) -> String {
    let Ok(stamp) = Timestamp::from_second(at.0.div_euclid(1000)) else {
        return "unknown".into();
    };
    let gone = (now().0 - at.0) / 1000;
    let long = gone.unsigned_abs();
    let long = match long {
        0..=119 => format!("{long} s"),
        120..=7199 => format!("{} min", long / 60),
        7200..=172_799 => format!("{} h", long / 3600),
        _ => format!("{} days", long / 86_400),
    };
    if gone < 0 {
        format!("{stamp} (in {long})")
    } else {
        format!("{stamp} ({long} ago)")
    }
}

pub(super) fn bytes(size: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if size < 1024 {
        return format!("{size} B");
    }
    let mut value = size as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub(super) fn duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1000..=119_999 => format!("{} s", ms / 1000),
        120_000..=7_199_999 => format!("{} min", ms / 60_000),
        7_200_000..=172_799_999 => format!("{} h", ms / 3_600_000),
        _ => format!("{} days", ms / 86_400_000),
    }
}

/// The beginning of a text, at most this many bytes.
pub(super) fn start(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

/// Without the fields that say nothing.
pub(super) fn plain(value: Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name, plain(value)))
                .filter(|(_, value)| match value {
                    Value::Null => false,
                    Value::String(text) => !text.is_empty(),
                    _ => true,
                })
                .collect(),
        ),
        Value::Array(rows) => Value::Array(rows.into_iter().map(plain).collect()),
        other => other,
    }
}

/// The answer as text. The longest list loses its end where it is too long, which is
/// said.
pub(super) fn text(value: Value) -> String {
    let mut value = plain(value);
    let mut left_out = 0;
    loop {
        let text = value.to_string();
        if text.len() <= ANSWER {
            return text;
        }
        let longest = value
            .as_object_mut()
            .into_iter()
            .flat_map(|fields| fields.values_mut())
            .filter_map(Value::as_array_mut)
            .max_by_key(|rows| rows.len());
        match longest {
            Some(rows) if rows.len() > 1 => {
                let keep = (rows.len() * ANSWER / text.len()).clamp(1, rows.len() - 1);
                left_out += rows.len() - keep;
                rows.truncate(keep);
                value["left_out"] = json!(format!(
                    "{left_out} more did not fit in this answer. Ask for something narrower."
                ));
            }
            _ => return format!("{} [cut: too long]", start(&text, ANSWER)),
        }
    }
}

fn hex(payload: &Payload) -> String {
    let mut out = String::new();
    for byte in payload.bytes.0.iter().take(BYTES) {
        let _ = write!(out, "{byte:02x}");
    }
    if payload.size > BYTES as u64 {
        out.push('…');
    }
    out
}

/// A body as it was read, or its first bytes.
pub(super) fn body(payload: &Payload) -> Value {
    let (format, text) = match &payload.read {
        Reading::Empty => ("empty".into(), String::new()),
        Reading::Json { text } => ("JSON".into(), text.clone()),
        Reading::Text { text } => ("text".into(), text.clone()),
        Reading::Protobuf {
            type_name,
            messages,
            ..
        } => (format!("Protobuf {type_name}"), messages.join("\n")),
        Reading::Binary => ("bytes that nothing fits, in hex".into(), hex(payload)),
        Reading::Failed { type_name, error } => {
            let kind = type_name.as_deref().unwrap_or("what its rule says");
            (format!("not {kind}: {error}. In hex"), hex(payload))
        }
    };
    let shown = start(&text, BODY);
    let cut = shown.len() < text.len() || payload.is_cut();
    json!({
        "format": format,
        "size": bytes(payload.size),
        "body": shown,
        "cut": cut.then_some("Only the beginning is shown. The whole body can be downloaded in Relay."),
    })
}

/// The changes of one letter that make one word of the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let next = (corner + usize::from(left != *right)).min(row[j].min(row[j + 1]) + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

/// That there is nothing of this name, and what the caller may have meant.
pub(super) fn missing(kind: &str, name: &str, there: &[String]) -> String {
    let lower = name.to_lowercase();
    let near = there
        .iter()
        .map(|other| {
            let other_lower = other.to_lowercase();
            let inside =
                !lower.is_empty() && (other_lower.contains(&lower) || lower.contains(&other_lower));
            let far = distance(start(&lower, 200), start(&other_lower, 200));
            (if inside { far.min(1) } else { far }, other)
        })
        .min()
        .filter(|(far, _)| *far <= (lower.chars().count() / 3).max(1));
    if let Some((_, near)) = near {
        return format!("There is no {kind} {name}. Did you mean {near}?");
    }
    if there.is_empty() {
        return format!("There is no {kind} {name}, and none at all that you may see.");
    }
    let some: Vec<_> = there.iter().take(30).map(String::as_str).collect();
    let more = if there.len() > some.len() {
        ", and more"
    } else {
        ""
    };
    format!(
        "There is no {kind} {name}. There are: {}{more}.",
        some.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_name_leads_to_the_right_one() {
        let there = ["ORDERS".to_owned(), "SENSORS".to_owned()];
        for name in ["ORDER", "orders", "ORDRES", "ORDERS_"] {
            let said = missing("stream", name, &there);
            assert!(said.ends_with("Did you mean ORDERS?"), "{said}");
        }
        assert_eq!(
            missing("stream", "invoices", &there),
            "There is no stream invoices. There are: ORDERS, SENSORS."
        );
        assert!(missing("stream", "x", &[]).contains("none at all"));
    }

    #[test]
    fn a_long_answer_loses_its_end_and_says_so() {
        let rows: Vec<_> = (0..5000).map(|i| json!({ "name": i })).collect();
        let text = text(json!({ "streams": rows, "none": null, "empty": "" }));
        assert!(text.len() <= ANSWER);
        let value: Value = serde_json::from_str(&text).unwrap();
        let kept = value["streams"].as_array().unwrap().len();
        let left = format!("{} more", 5000 - kept);
        assert!(value["left_out"].as_str().unwrap().starts_with(&left));
        assert!(value.get("none").is_none() && value.get("empty").is_none());
    }

    #[test]
    fn numbers_have_units() {
        assert_eq!(bytes(1000), "1000 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(5 << 30), "5.0 GiB");
        assert_eq!(duration(90_000), "90 s");
        assert_eq!(duration(3 * 86_400_000), "3 days");
        let past = Time(now().0 - 600_000);
        assert!(time(past).ends_with("Z (10 min ago)"), "{}", time(past));
    }
}
