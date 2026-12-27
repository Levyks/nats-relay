//! Bytes to what a screen shows. Nothing here panics, whatever the bytes, and
//! depth, size and count are limited.

use crate::rules::{self, step};
use crate::{Schemas, json};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use prost_reflect::{
    DynamicMessage, Kind, MapKey, MessageDescriptor, ReflectMessage as _, SerializeOptions, Value,
};
use relay_api::Blob;
use relay_api::decode::{Format, Prefix, Profile};
use relay_api::messages::{Payload, Reading, Step};
use std::fmt::Write as _;

/// Longer bodies are not read as Protobuf.
pub const DECODE_LIMIT: usize = 2 << 20;
/// The most messages of a batch.
pub const BATCH: u32 = 4096;
/// Longer JSON and text are not checked, only their beginning is shown.
const CHECK_LIMIT: usize = 16 << 20;
/// The text of all messages of one body.
const TEXT: usize = 512 << 10;
/// Values in all messages of one body.
const VALUES: usize = 100_000;
/// Messages within messages, also through `Any`.
const DEPTH: usize = 64;

/// What the rules expect of a body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Expect<'a> {
    #[default]
    Guess,
    Json,
    Text,
    Binary,
    Type {
        name: &'a str,
        /// The count header of a batch and how its messages are told apart.
        batch: Option<(&'a str, Prefix)>,
    },
}

/// Splits a batch of `count` messages. A count of 1 is one message without a
/// prefix.
pub fn unpack(body: &[u8], count: u32, prefix: Prefix) -> Result<Vec<&[u8]>, String> {
    if count == 1 {
        return Ok(vec![body]);
    }
    if count == 0 || count > BATCH {
        return Err(format!("A batch of {count} messages cannot be read."));
    }
    let name = match prefix {
        Prefix::Varint => "varint",
        Prefix::U32Le => "4-byte little endian",
        Prefix::U32Be => "4-byte big endian",
    };
    let wrong = |n: u32| {
        format!("The {name} length prefix of message {n} of {count} does not fit the bytes.")
    };
    let mut rest = body;
    let mut messages = Vec::new();
    for n in 1..=count {
        let size = match prefix {
            Prefix::Varint => {
                let before = rest.len();
                let size = prost::encoding::decode_varint(&mut rest).map_err(|_| wrong(n))?;
                debug_assert!(rest.len() < before);
                usize::try_from(size).map_err(|_| wrong(n))?
            }
            Prefix::U32Le | Prefix::U32Be => {
                let (head, tail) = rest.split_first_chunk::<4>().ok_or_else(|| wrong(n))?;
                rest = tail;
                let size = match prefix {
                    Prefix::U32Le => u32::from_le_bytes(*head),
                    _ => u32::from_be_bytes(*head),
                };
                size as usize
            }
        };
        let (message, tail) = rest.split_at_checked(size).ok_or_else(|| wrong(n))?;
        messages.push(message);
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(format!(
            "{} bytes are left after the {count} messages: the {name} prefix does not fit.",
            rest.len()
        ));
    }
    Ok(messages)
}

/// Reads a body as the rules of its subject say.
pub fn read_message(
    schemas: &Schemas,
    profiles: &[Profile],
    subject: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Payload {
    let found = rules::resolve(profiles, schemas, subject, headers);
    let expect = match &found.format {
        Format::Guess => Expect::Guess,
        Format::Json => Expect::Json,
        Format::Text => Expect::Text,
        Format::Binary => Expect::Binary,
        Format::Protobuf { type_name, .. } => Expect::Type {
            name: type_name,
            batch: found
                .profile
                .and_then(|p| p.calls.as_ref())
                .and_then(|c| Some((rules::header(headers, &c.count_header)?, c.batch))),
        },
    };
    read(schemas, body, &expect, found.steps)
}

/// The count that a header gives.
pub(crate) fn count_of(text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|n| (1..=BATCH).contains(n))
        .ok_or_else(|| format!("\u{201c}{text}\u{201d} is not a count of messages."))
}

/// Reads `body` as `expect` says, and adds how to `steps`.
pub fn read(schemas: &Schemas, body: &[u8], expect: &Expect<'_>, mut steps: Vec<Step>) -> Payload {
    let shown = &body[..body.len().min(Payload::SHOWN)];
    let read = match expect {
        Expect::Guess => guess(body, shown, &mut steps),
        Expect::Binary => Reading::Binary,
        Expect::Json if body.len() <= CHECK_LIMIT && json::is_json(body) => Reading::Json {
            text: indented(shown),
        },
        Expect::Json => failed(None, "The bytes are not JSON."),
        Expect::Text => match prefix_text(body, shown) {
            Some(text) => Reading::Text { text },
            None => failed(None, "The bytes are not UTF-8 text."),
        },
        Expect::Type { name, batch } => typed(schemas, name, body, *batch, &mut steps),
    };
    if body.len() > shown.len() {
        steps.push(step("cut", body.len().to_string(), shown.len().to_string()));
    }
    Payload {
        size: body.len() as u64,
        bytes: Blob(shown.to_vec()),
        read,
        steps,
    }
}

fn failed(type_name: Option<&str>, error: impl Into<String>) -> Reading {
    Reading::Failed {
        type_name: type_name.map(str::to_owned),
        error: error.into(),
    }
}

/// The shown part as text, if all of it is UTF-8.
fn prefix_text(body: &[u8], shown: &[u8]) -> Option<String> {
    if body.len() <= CHECK_LIMIT {
        std::str::from_utf8(body).ok()?;
    }
    match std::str::from_utf8(shown) {
        Ok(text) => Some(text.to_owned()),
        // The cut went through a character.
        Err(e) if e.error_len().is_none() && shown.len() < body.len() => {
            Some(String::from_utf8_lossy(&shown[..e.valid_up_to()]).into_owned())
        }
        Err(_) => None,
    }
}

fn indented(shown: &[u8]) -> String {
    let text = String::from_utf8_lossy(shown);
    json::indent(&text, 4 * Payload::SHOWN).unwrap_or_else(|| text.into_owned())
}

fn guess(body: &[u8], shown: &[u8], steps: &mut Vec<Step>) -> Reading {
    let (read, found) = if body.is_empty() {
        (Reading::Empty, "empty")
    } else if looks_like_json(body) && body.len() <= CHECK_LIMIT && json::is_json(body) {
        (
            Reading::Json {
                text: indented(shown),
            },
            "JSON",
        )
    } else {
        let plain = |c: char| !c.is_control() || matches!(c, '\t' | '\n' | '\r');
        match prefix_text(body, shown).filter(|text| text.chars().all(plain)) {
            Some(text) => (Reading::Text { text }, "text"),
            None => (Reading::Binary, "binary"),
        }
    };
    steps.push(step("format", "bytes", found));
    read
}

fn looks_like_json(body: &[u8]) -> bool {
    let first = body.iter().find(|b| !b.is_ascii_whitespace());
    matches!(first, Some(b'{' | b'[' | b'"' | b'-' | b'0'..=b'9'))
        || matches!(body.trim_ascii(), b"true" | b"false" | b"null")
}

fn typed(
    schemas: &Schemas,
    name: &str,
    body: &[u8],
    batch: Option<(&str, Prefix)>,
    steps: &mut Vec<Step>,
) -> Reading {
    let Some(descriptor) = schemas.message(name) else {
        return failed(Some(name), format!("No schema declares the type {name}."));
    };
    if body.len() > DECODE_LIMIT {
        return failed(Some(name), "Too large to read as Protobuf.");
    }
    let parts = match batch {
        None => Ok(vec![body]),
        Some((count, prefix)) => count_of(count).and_then(|count| {
            if count > 1 {
                steps.push(step("batch", count.to_string(), format!("{prefix:?}")));
            }
            unpack(body, count, prefix)
        }),
    };
    let parts = match parts {
        Ok(parts) => parts,
        Err(error) => return failed(Some(name), error),
    };
    let mut writer = Writer {
        schemas,
        out: String::new(),
        values: VALUES,
        unknown: false,
        cut: false,
    };
    let mut messages = Vec::new();
    let mut written = 0;
    let total = parts.len();
    for part in parts {
        let message = match DynamicMessage::decode(descriptor.clone(), part) {
            Ok(message) => message,
            Err(error) => {
                let which = match total {
                    1 => String::new(),
                    _ => format!("message {}: ", messages.len() + 1),
                };
                return failed(
                    Some(name),
                    format!("{which}these bytes are not a {name} ({error})."),
                );
            }
        };
        writer.out.clear();
        if let Err(error) = writer.message(&message, 0) {
            return failed(Some(name), error);
        }
        written += writer.out.len();
        messages.push(match json::indent(&writer.out, 4 * TEXT) {
            // What was cut is no JSON any more.
            Some(text) if !writer.cut => text,
            _ => writer.out.clone(),
        });
        if writer.cut || written >= TEXT {
            break;
        }
    }
    if writer.cut || messages.len() < total {
        steps.push(step("cut", total.to_string(), messages.len().to_string()));
    }
    Reading::Protobuf {
        type_name: descriptor.full_name().to_owned(),
        messages,
        unknown_fields: writer.unknown,
    }
}

/// Writes a message as the JSON that Protobuf defines. Of its own so as to limit
/// what it writes, and so that an `Any` of a type nobody knows still shows.
struct Writer<'a> {
    schemas: &'a Schemas,
    out: String,
    values: usize,
    unknown: bool,
    cut: bool,
}

fn quoted(out: &mut String, text: &str) {
    out.push_str(&serde_json::Value::from(text).to_string());
}

/// Whether JSON writes the type as something else than an object of its fields.
fn has_own_form(descriptor: &MessageDescriptor) -> bool {
    matches!(
        descriptor.full_name().strip_prefix("google.protobuf."),
        Some(
            "Timestamp"
                | "Duration"
                | "Struct"
                | "Value"
                | "ListValue"
                | "FieldMask"
                | "Empty"
                | "BoolValue"
                | "StringValue"
                | "BytesValue"
                | "Int32Value"
                | "Int64Value"
                | "UInt32Value"
                | "UInt64Value"
                | "FloatValue"
                | "DoubleValue"
        )
    )
}

impl Writer<'_> {
    fn message(&mut self, message: &DynamicMessage, depth: usize) -> Result<(), String> {
        self.unknown |= message.unknown_fields().next().is_some();
        let descriptor = message.descriptor();
        if descriptor.full_name() == "google.protobuf.Any" {
            return self.any(message, depth);
        }
        if has_own_form(&descriptor) {
            let mut bytes = Vec::new();
            let mut serializer = serde_json::Serializer::new(&mut bytes);
            message
                .serialize_with_options(&mut serializer, &SerializeOptions::new())
                .map_err(|error| error.to_string())?;
            self.out.push_str(&String::from_utf8_lossy(&bytes));
            return Ok(());
        }
        self.out.push('{');
        self.fields(message, depth, false)?;
        self.out.push('}');
        Ok(())
    }

    /// The fields that are set. `after` says that something precedes them.
    fn fields(
        &mut self,
        message: &DynamicMessage,
        depth: usize,
        mut after: bool,
    ) -> Result<(), String> {
        let fields = message
            .fields()
            .map(|(field, value)| (field.json_name().to_owned(), field.kind(), value));
        let extensions = message
            .extensions()
            .map(|(field, value)| (format!("[{}]", field.full_name()), field.kind(), value));
        for (name, kind, value) in fields.chain(extensions) {
            if self.full() {
                break;
            }
            if std::mem::replace(&mut after, true) {
                self.out.push(',');
            }
            quoted(&mut self.out, &name);
            self.out.push(':');
            self.value(value, &kind, depth)?;
        }
        Ok(())
    }

    fn full(&mut self) -> bool {
        self.cut |= self.values == 0 || self.out.len() >= TEXT;
        self.cut
    }

    fn value(&mut self, value: &Value, kind: &Kind, depth: usize) -> Result<(), String> {
        self.values = self.values.saturating_sub(1);
        match value {
            Value::Bool(v) => self.out.push_str(if *v { "true" } else { "false" }),
            Value::I32(v) => _ = write!(self.out, "{v}"),
            Value::U32(v) => _ = write!(self.out, "{v}"),
            // JSON readers lose digits of large numbers, so these are strings.
            Value::I64(v) => _ = write!(self.out, "\"{v}\""),
            Value::U64(v) => _ = write!(self.out, "\"{v}\""),
            Value::F32(v) if v.is_finite() => _ = write!(self.out, "{v}"),
            Value::F64(v) if v.is_finite() => _ = write!(self.out, "{v}"),
            Value::F32(v) => self.special(f64::from(*v)),
            Value::F64(v) => self.special(*v),
            Value::String(v) => {
                let left = TEXT.saturating_sub(self.out.len());
                if v.len() > left {
                    self.cut = true;
                    quoted(&mut self.out, &v[..v.floor_char_boundary(left)]);
                } else {
                    quoted(&mut self.out, v);
                }
            }
            Value::Bytes(v) => {
                let fits = v.len().min(TEXT.saturating_sub(self.out.len()) / 4 * 3);
                self.cut |= fits < v.len();
                self.out.push('"');
                STANDARD.encode_string(&v[..fits], &mut self.out);
                self.out.push('"');
            }
            Value::EnumNumber(number) => match kind {
                Kind::Enum(e) if e.full_name() == "google.protobuf.NullValue" => {
                    self.out.push_str("null");
                }
                Kind::Enum(e) => match e.get_value(*number) {
                    Some(value) => quoted(&mut self.out, value.name()),
                    None => _ = write!(self.out, "{number}"),
                },
                _ => _ = write!(self.out, "{number}"),
            },
            Value::Message(message) => {
                if depth >= DEPTH {
                    self.cut = true;
                    self.out.push_str("\"…\"");
                } else {
                    self.message(message, depth + 1)?;
                }
            }
            Value::List(list) => {
                self.out.push('[');
                for (i, item) in list.iter().enumerate() {
                    if self.full() {
                        break;
                    }
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.value(item, kind, depth)?;
                }
                self.out.push(']');
            }
            Value::Map(map) => {
                let Kind::Message(entry) = kind else {
                    return Err("A map without a type.".into());
                };
                let kind = entry.map_entry_value_field().kind();
                let mut entries: Vec<(&MapKey, &Value)> = map.iter().collect();
                entries.sort_by_cached_key(|(key, _)| key_text(key));
                self.out.push('{');
                for (i, (key, item)) in entries.into_iter().enumerate() {
                    if self.full() {
                        break;
                    }
                    if i > 0 {
                        self.out.push(',');
                    }
                    quoted(&mut self.out, &key_text(key));
                    self.out.push(':');
                    self.value(item, &kind, depth)?;
                }
                self.out.push('}');
            }
        }
        Ok(())
    }

    fn special(&mut self, v: f64) {
        self.out.push_str(if v.is_nan() {
            "\"NaN\""
        } else if v > 0.0 {
            "\"Infinity\""
        } else {
            "\"-Infinity\""
        });
    }

    fn any(&mut self, message: &DynamicMessage, depth: usize) -> Result<(), String> {
        let url = message
            .get_field_by_name("type_url")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let value = message
            .get_field_by_name("value")
            .and_then(|v| v.as_bytes().cloned())
            .unwrap_or_default();
        if url.is_empty() && value.is_empty() {
            self.out.push_str("{}");
            return Ok(());
        }
        let name = url.rsplit('/').next().unwrap_or_default();
        let inner = self
            .schemas
            .message(name)
            .filter(|_| depth < DEPTH)
            .and_then(|d| DynamicMessage::decode(d, value.clone()).ok());
        self.out.push_str("{\"@type\":");
        quoted(&mut self.out, &url);
        match inner {
            Some(inner) if has_own_form(&inner.descriptor()) => {
                self.out.push_str(",\"value\":");
                self.message(&inner, depth + 1)?;
            }
            Some(inner) if inner.descriptor().full_name() != "google.protobuf.Any" => {
                self.unknown |= inner.unknown_fields().next().is_some();
                self.fields(&inner, depth + 1, true)?;
            }
            Some(inner) => {
                self.out.push_str(",\"value\":");
                self.message(&inner, depth + 1)?;
            }
            // Not a type of these schemas: the bytes, as they are.
            None => {
                self.out.push_str(",\"value\":");
                self.value(&Value::Bytes(value), &Kind::Bytes, depth)?;
            }
        }
        self.out.push('}');
        Ok(())
    }
}

fn key_text(key: &MapKey) -> String {
    match key {
        MapKey::Bool(v) => v.to_string(),
        MapKey::I32(v) => v.to_string(),
        MapKey::I64(v) => v.to_string(),
        MapKey::U32(v) => v.to_string(),
        MapKey::U64(v) => v.to_string(),
        MapKey::String(v) => v.clone(),
    }
}

/// A body in one line, and its format or type.
pub fn preview(payload: &Payload) -> (String, String) {
    const LINE: usize = 160;
    let line = |text: &str| -> String {
        // Lines become one, with a space between words but not inside brackets.
        let mut parts = String::new();
        for part in text.lines().map(str::trim).filter(|part| !part.is_empty()) {
            let tight =
                parts.is_empty() || parts.ends_with(['{', '[']) || part.starts_with(['}', ']']);
            if !tight {
                parts.push(' ');
            }
            parts.push_str(part);
            if parts.len() > 4 * LINE {
                break;
            }
        }
        let mut out = String::new();
        for c in parts.chars() {
            if out.len() >= LINE {
                out.push('…');
                break;
            }
            out.push(if c.is_control() { ' ' } else { c });
        }
        out
    };
    match &payload.read {
        Reading::Empty => (String::new(), "Empty".into()),
        Reading::Json { text } => (line(text), "JSON".into()),
        Reading::Text { text } => (line(text), "Text".into()),
        Reading::Protobuf {
            type_name,
            messages,
            ..
        } => (
            line(messages.first().map_or("", String::as_str)),
            type_name.clone(),
        ),
        Reading::Binary => {
            let head = payload.bytes.0.iter().take(24);
            let mut out = String::new();
            for byte in head {
                let _ = write!(out, "{byte:02x} ");
            }
            (out.trim_end().to_owned(), "Binary".into())
        }
        Reading::Failed { type_name, error } => (
            line(error),
            type_name.clone().unwrap_or_else(|| "Binary".into()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_joins_lines_without_gluing_words() {
        let line = |body: &str| {
            preview(&read(
                &Schemas::default(),
                body.as_bytes(),
                &Expect::Guess,
                Vec::new(),
            ))
            .0
        };
        assert_eq!(line("hello\n  world\n\nagain"), "hello world again");
        assert_eq!(
            line("{\"n\": 1, \"list\": [1, 2]}"),
            "{\"n\": 1, \"list\": [1, 2]}"
        );
        assert!(line(&"word ".repeat(200)).ends_with('…'));
    }

    use crate::encode::to_protobuf;
    use crate::rules::tests::profile;
    use crate::schema::tests::shop;

    fn text(payload: &Payload) -> String {
        preview(payload).0
    }

    fn order(json: &str) -> Vec<u8> {
        to_protobuf(&shop(), "shop.v1.Order", json).unwrap()
    }

    #[test]
    fn bytes_are_told_apart() {
        let schemas = Schemas::default();
        let read = |body: &[u8]| read(&schemas, body, &Expect::Guess, Vec::new()).read;
        assert_eq!(read(b""), Reading::Empty);
        assert!(matches!(read(br#"{"a": 1.10}"#), Reading::Json { text } if text.contains("1.10")));
        assert!(matches!(read(b"hello\nworld"), Reading::Text { .. }));
        assert!(matches!(read(b"{not json"), Reading::Text { .. }));
        assert_eq!(read(&[0, 159, 146, 150]), Reading::Binary);
    }

    #[test]
    fn protobuf_reads_with_proper_names() {
        let body = order(
            r#"{"orderId":"o-1","version":"9007199254740993","placedAt":"2020-01-02T03:04:05Z","labels":{"b":"2","a":"1"},"status":"STATUS_PAID"}"#,
        );
        let payload = read_message(&shop(), &[profile()], "orders.new", &[], &body);
        let Reading::Protobuf {
            type_name,
            messages,
            unknown_fields,
        } = &payload.read
        else {
            panic!("{payload:?}")
        };
        assert_eq!(type_name, "shop.v1.Order");
        assert!(!unknown_fields);
        let value: serde_json::Value = serde_json::from_str(&messages[0]).unwrap();
        assert_eq!(value["orderId"], "o-1");
        assert_eq!(value["version"], "9007199254740993");
        assert_eq!(value["placedAt"], "2020-01-02T03:04:05Z");
        assert_eq!(value["status"], "STATUS_PAID");
        assert!(payload.steps.iter().any(|s| s.what == "type"));
        assert_eq!(preview(&payload).1, "shop.v1.Order");
    }

    #[test]
    fn a_zero_byte_message_is_a_message() {
        let payload = read_message(&shop(), &[profile()], "rpc.Orders.web.Get", &[], b"");
        assert!(matches!(&payload.read, Reading::Protobuf { messages, .. } if messages == &["{}"]));
    }

    #[test]
    fn unknown_fields_and_unfit_bytes_are_said() {
        let mut body = order(r#"{"orderId":"o-1"}"#);
        body.extend([0xf8, 0x06, 0x01]);
        let payload = read_message(&shop(), &[profile()], "orders.new", &[], &body);
        assert!(matches!(
            payload.read,
            Reading::Protobuf {
                unknown_fields: true,
                ..
            }
        ));
        let payload = read_message(&shop(), &[profile()], "orders.new", &[], &[0xff; 5]);
        assert!(
            matches!(payload.read, Reading::Failed { .. }),
            "{payload:?}"
        );
        assert_eq!(payload.bytes.0.len(), 5);
    }

    #[test]
    fn any_is_opened_when_the_type_is_known() {
        let schemas = shop();
        let known =
            order(r#"{"extra":{"@type":"type.googleapis.com/shop.v1.Money","currency":"EUR"}}"#);
        let payload = read_message(&schemas, &[profile()], "orders.a", &[], &known);
        assert!(
            text(&payload).contains("\"currency\": \"EUR\""),
            "{payload:?}"
        );
        // An Any of a type that no schema has: field 6 holds url and value.
        let inner = [&[0x0a, 7][..], b"x/y.z.Q", &[0x12, 1, 9]].concat();
        let body = [&[0x32, inner.len() as u8][..], &inner].concat();
        let payload = read_message(&schemas, &[profile()], "orders.a", &[], &body);
        assert!(
            text(&payload).contains("y.z.Q") && text(&payload).contains("CQ=="),
            "{payload:?}"
        );
    }

    #[test]
    fn batches_split_by_their_prefix() {
        let two = [&[1, b'a'][..], &[2, b'b', b'c']].concat();
        assert_eq!(unpack(&two, 2, Prefix::Varint).unwrap(), [&b"a"[..], b"bc"]);
        let le = [1, 0, 0, 0, b'a', 0, 0, 0, 0];
        assert_eq!(unpack(&le, 2, Prefix::U32Le).unwrap(), [&b"a"[..], b""]);
        let error = unpack(&two, 2, Prefix::U32Be).unwrap_err();
        assert!(
            error.contains("4-byte big endian") && error.contains("does not fit"),
            "{error}"
        );
        assert!(unpack(&two, 3, Prefix::Varint).is_err());
        assert!(unpack(&two, 0, Prefix::Varint).is_err());
        assert!(unpack(&two, u32::MAX, Prefix::Varint).is_err());
    }

    /// A small generator, so that the test is the same every time.
    fn noise(seed: &mut u64) -> u8 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 24) as u8
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        let schemas = shop();
        let all = [profile()];
        let good = order(
            r#"{"orderId":"o","lines":[{"sku":"a","quantity":2}],"total":{"units":"4"},"extra":{"@type":"t/shop.v1.Node","name":"n"},"labels":{"k":"v"}}"#,
        );
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        for round in 0..6000 {
            let mut body: Vec<u8> = if round % 2 == 0 {
                (0..round % 200).map(|_| noise(&mut seed)).collect()
            } else {
                good.clone()
            };
            if !body.is_empty() {
                let at = usize::from(noise(&mut seed)) % body.len();
                body[at] = noise(&mut seed);
                body.truncate(body.len() - usize::from(noise(&mut seed)) % 3 % body.len());
            }
            let count = vec![("Rpc-Count".to_owned(), noise(&mut seed).to_string())];
            for subject in ["orders.a", "rpc.Orders.w.Get", "other"] {
                let payload = read_message(&schemas, &all, subject, &count, &body);
                preview(&payload);
            }
            for prefix in [Prefix::Varint, Prefix::U32Le, Prefix::U32Be] {
                let _ = unpack(&body, 3, prefix);
            }
        }
    }

    #[test]
    fn depth_count_and_size_are_limited() {
        let schemas = shop();
        let node = Expect::Type {
            name: "shop.v1.Node",
            batch: None,
        };
        // Node.next within Node.next, far beyond what anyone nests.
        let mut deep = Vec::new();
        for _ in 0..2000 {
            let mut outer = vec![0x12];
            prost::encoding::encode_varint(deep.len() as u64, &mut outer);
            outer.extend(deep);
            deep = outer;
        }
        assert!(matches!(
            read(&schemas, &deep, &node, Vec::new()).read,
            Reading::Failed { .. }
        ));
        // Half a million empty children.
        let wide = [0x0a, 0x00].repeat(500_000);
        let payload = read(&schemas, &wide, &node, Vec::new());
        assert!(payload.is_cut());
        let Reading::Protobuf { messages, .. } = &payload.read else {
            panic!()
        };
        assert!(messages[0].len() < 2 * TEXT);
        assert!(payload.steps.iter().any(|s| s.what == "cut"));
        // Any within Any, each a new message to the decoder.
        let mut any = Vec::new();
        for _ in 0..5000 {
            let url = b"/google.protobuf.Any";
            let mut outer = vec![0x0a, url.len() as u8];
            outer.extend(url);
            outer.push(0x12);
            prost::encoding::encode_varint(any.len() as u64, &mut outer);
            outer.extend(any);
            any = outer;
        }
        let expect = Expect::Type {
            name: "google.protobuf.Any",
            batch: None,
        };
        read(&schemas, &any, &expect, Vec::new());
        let long = "é".repeat(Payload::SHOWN);
        let payload = read(&schemas, long.as_bytes(), &Expect::Guess, Vec::new());
        assert!(payload.is_cut() && matches!(payload.read, Reading::Text { .. }));
    }
}
