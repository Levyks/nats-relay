//! A message body on screen, the same wherever one is shown.

use crate::Relay;
use crate::parts::under_tabs;
use relay_api::ClusterId;
use relay_api::messages::{Draft, Encoding, Payload, Reading, Step};
use sagui::prelude::*;
use sagui_extras::hex_view;
use std::fmt::Write as _;
use std::rc::Rc;

sagui_i18n::load! {
    en: "locales/payload/en.toml",
    pt_br: "locales/payload/pt-BR.toml",
}

/// What the Message lab starts with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Seed {
    pub draft: Draft,
    /// What the draft could not carry as it was.
    pub note: Option<Note>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Note {
    /// Fields that the schema does not know are not in the JSON.
    Unknown,
    /// Several messages in one body cannot be written as one, so it is bytes.
    Batch,
}

/// The message as a draft: text and JSON as text, Protobuf as JSON with its type, and
/// anything else as base64. `None` where only a part of the body is here.
pub(crate) fn seed(subject: &str, headers: &[(String, String)], payload: &Payload) -> Option<Seed> {
    if payload.is_cut() {
        return None;
    }
    let base64 = || {
        let text = serde_json::to_value(&payload.bytes);
        let text = text.ok().and_then(|v| v.as_str().map(str::to_owned));
        (text.unwrap_or_default(), Encoding::Base64, None)
    };
    let (body, encoding, note) = match &payload.read {
        Reading::Empty => (String::new(), Encoding::Text, None),
        Reading::Json { text } => (text.clone(), Encoding::Text, None),
        // Only if it is what was sent: not unpacked, and nothing an editor changes.
        Reading::Text { text }
            if text.as_bytes() == payload.bytes.0
                && !text.contains(|c: char| c.is_control() && c != '\n' && c != '\t') =>
        {
            (text.clone(), Encoding::Text, None)
        }
        Reading::Protobuf {
            type_name,
            messages,
            unknown_fields,
        } => match &messages[..] {
            // A shortened text would send something else.
            [message] if payload.steps.iter().all(|s| s.what != "cut") => {
                let type_name = type_name.clone();
                let note = unknown_fields.then_some(Note::Unknown);
                (message.clone(), Encoding::Protobuf { type_name }, note)
            }
            _ => {
                let (body, encoding, _) = base64();
                (body, encoding, Some(Note::Batch))
            }
        },
        _ => base64(),
    };
    Some(Seed {
        draft: Draft {
            subject: subject.to_owned(),
            headers: headers.to_vec(),
            body,
            encoding,
        },
        note,
    })
}

/// "Open in Message lab" for a message that is on screen.
pub(crate) fn to_lab(
    relay: Relay,
    cluster: ClusterId,
    subject: &str,
    headers: &[(String, String)],
    payload: &Payload,
) -> AnyView {
    let t = translations().lab;
    let open = button(t.open).icon(sagui_icons::SQUARE_TERMINAL);
    match seed(subject, headers, payload) {
        Some(seed) => open
            .on_click(move || relay.open_in_lab(cluster, seed.clone()))
            .boxed(),
        None => col![
            row![open.enabled(false)],
            text(t.too_large).caption().muted().wrap()
        ]
        .gap(4)
        .stretch()
        .boxed(),
    }
}

/// Shows a body as it was read, with its bytes and how it was read a tab away.
pub fn payload_view(payload: Payload) -> impl View {
    let t = translations().body;
    let payload = Rc::new(payload);
    let tab = signal(0_usize);
    tab_control(
        tab,
        vec![
            tab_item(t.decoded, under_tabs(decoded(&payload))),
            tab_item(t.hex, under_tabs(hex(&payload))),
            tab_item(t.how, under_tabs(how(&payload.steps))),
        ],
    )
    .accessible_label(t.label)
}

fn copy_button(label: sagui_i18n::Text, copied: impl Fn() -> String + 'static) -> impl View {
    button(label)
        .icon(sagui_icons::COPY)
        .quiet()
        .on_click_with(move |cx| cx.clipboard_set(&copied()))
}

fn code(text: String, language: syntax::Language) -> AnyView {
    code_box(text)
        .language(language)
        .line_numbers(false)
        .quiet()
        .rows(2, 16)
        .accessible_label(translations().body.text)
        .boxed()
}

fn note(text_of: impl Into<String>) -> AnyView {
    text(text_of.into()).muted().wrap().boxed()
}

/// The body as what it was read as, with what is odd about it above.
pub(crate) fn decoded(payload: &Payload) -> AnyView {
    let t = translations().body;
    let mut parts: Vec<AnyView> = Vec::new();
    for problem in payload.steps.iter().filter(|s| s.what == "problem") {
        parts.push(
            info_bar(problem.result.clone())
                .title(t.check)
                .warning()
                .boxed(),
        );
    }
    if payload.is_cut() {
        let line = t.cut_bytes(payload.bytes.0.len(), payload.size);
        parts.push(info_bar(line).warning().boxed());
    }
    match &payload.read {
        Reading::Empty => parts.push(note(t.empty.get())),
        Reading::Binary => parts.push(note(t.binary.get())),
        Reading::Json { text: body } => {
            let copied = body.clone();
            parts.push(row![copy_button(t.copy, move || copied.clone())].boxed());
            parts.push(code(body.clone(), syntax::JSON));
        }
        Reading::Text { text: body } => {
            let copied = body.clone();
            parts.push(row![copy_button(t.copy, move || copied.clone())].boxed());
            parts.push(code(body.clone(), syntax::PLAIN));
        }
        Reading::Protobuf {
            type_name,
            messages,
            unknown_fields,
        } => {
            if *unknown_fields {
                parts.push(info_bar(t.unknown).warning().boxed());
            }
            if let Some(cut) = payload.steps.iter().find(|s| s.what == "cut")
                && !payload.is_cut()
            {
                let shown = cut.result.parse().unwrap_or(0_u64);
                let total = cut.from.parse().unwrap_or(0_u64);
                parts.push(info_bar(t.cut_messages(shown, total)).warning().boxed());
            }
            parts.push(protobuf(type_name.clone(), messages.clone()));
        }
        Reading::Failed { type_name, error } => {
            let title = match type_name {
                Some(name) => format!("{}: {name}", t.failed.get()),
                None => t.failed.get(),
            };
            parts.push(info_bar(error.clone()).title(title).danger().boxed());
            parts.push(bytes_box(&payload.bytes.0));
        }
    }
    column(parts).gap(8).stretch().boxed()
}

/// The messages of one body; a batch lets one choose among them.
fn protobuf(type_name: String, messages: Vec<String>) -> AnyView {
    let t = translations().body;
    let chosen = signal(0_usize);
    let count = messages.len();
    let messages = Rc::new(messages);
    let current = {
        let messages = messages.clone();
        move || {
            messages
                .get(chosen.get())
                .or(messages.first())
                .cloned()
                .unwrap_or_default()
        }
    };
    let copied = current.clone();
    let mut head: Vec<AnyView> = vec![text(type_name).monospace().bold().wrap().boxed()];
    if count > 1 && count <= 12 {
        head.push(
            segmented((0..count).collect::<Vec<_>>(), chosen)
                .format_label(|i| format!("#{}", i + 1))
                .accessible_label(t.batch)
                .boxed(),
        );
    } else if count > 1 {
        let picked = Binding::new(
            move || Some(chosen.get()),
            move |i: Option<usize>| chosen.set(i.unwrap_or(0)),
        );
        head.push(
            select((0..count).collect::<Vec<_>>(), |i| *i)
                .format_label(|i| format!("#{}", i + 1))
                .selected(picked)
                .accessible_label(t.batch)
                .boxed(),
        );
    }
    head.push(copy_button(t.copy, copied).boxed());
    let body = code_box(current)
        .language(syntax::JSON)
        .line_numbers(false)
        .quiet()
        .rows(2, 16)
        .accessible_label(t.text);
    col![
        wrap_panel(head).spacing_xy(12.0, 6.0).align_controls(),
        body
    ]
    .gap(8)
    .stretch()
    .boxed()
}

fn bytes_box(bytes: &[u8]) -> AnyView {
    hex_view(bytes.to_vec())
        .accessible_label(translations().body.bytes.get())
        .height(220.0)
        .boxed()
}

/// The bytes as they are.
pub(crate) fn hex(payload: &Payload) -> AnyView {
    let t = translations().body;
    let bytes = payload.bytes.0.clone();
    let copied = move || {
        let mut out = String::with_capacity(bytes.len() * 3);
        for byte in &bytes {
            let _ = write!(out, "{byte:02x} ");
        }
        out.truncate(out.trim_end().len());
        out
    };
    let mut parts: Vec<AnyView> = vec![row![copy_button(t.copy_hex, copied)].boxed()];
    if payload.is_cut() {
        let line = t.cut_bytes(payload.bytes.0.len(), payload.size);
        parts.push(info_bar(line).warning().boxed());
    }
    parts.push(bytes_box(&payload.bytes.0));
    column(parts).gap(8).stretch().boxed()
}

fn what(step: &str) -> String {
    let t = translations().body;
    let known = match step {
        "rule" => t.rule,
        "token" => t.token,
        "method" => t.method,
        "type" => t.r#type,
        "format" => t.format,
        "batch" => t.prefix,
        "cut" => t.cut,
        "problem" => t.problem,
        "call" => t.call,
        "reply" => t.reply,
        "stream" => t.stream,
        other => return other.to_owned(),
    };
    known.get()
}

/// Words that the backend says in English, in the language of the screen.
fn origin(from: &str) -> String {
    let t = translations().body;
    let known = match from {
        "bytes" => t.from_bytes,
        "id" => return String::new(),
        "reply subject" => t.from_reply,
        "control type of the profile" => t.from_control,
        "open type of the profile" => t.from_open,
        "call id header" => t.from_id_header,
        "stream token" => t.from_stream,
        "stream token is the call id" => t.from_stream_id,
        "named in the opening frames" => t.from_named,
        "the only call it can be" => t.from_only,
        other => return other.to_owned(),
    };
    known.get()
}

/// What Relay concluded and from what, in order.
pub(crate) fn how(steps: &[Step]) -> AnyView {
    let t = translations().body;
    if steps.is_empty() {
        return note(t.no_steps.get());
    }
    let items: Vec<_> = steps
        .iter()
        .map(|step| {
            let from = origin(&step.from);
            let value = match step.what.as_str() {
                "cut" => format!("{} → {}", step.from, step.result),
                _ if from.is_empty() => step.result.clone(),
                _ => format!("{from} → {}", step.result),
            };
            detail(what(&step.what), value).monospace()
        })
        .collect();
    details().items(items).lines().boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_api::Blob;

    #[test]
    fn text_goes_to_the_lab_as_text_unless_that_would_change_it() {
        let seeded = |bytes: &[u8], text: &str| {
            let payload = Payload {
                size: bytes.len() as u64,
                bytes: Blob(bytes.to_vec()),
                read: Reading::Text { text: text.into() },
                steps: Vec::new(),
            };
            seed("a.b", &[], &payload).unwrap().draft
        };
        let draft = seeded("olá\n".as_bytes(), "olá\n");
        assert_eq!(
            (draft.body.as_str(), draft.encoding),
            ("olá\n", Encoding::Text)
        );
        // Unpacked from something else, and a line end that an editor would change.
        for (bytes, text) in [(&b"\x1f\x8b"[..], "hello"), (b"a\r\nb", "a\r\nb")] {
            assert_eq!(seeded(bytes, text).encoding, Encoding::Base64);
        }
    }
}
