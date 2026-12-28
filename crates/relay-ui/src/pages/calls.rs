//! The RPC inspector: recorded calls beside the frames of one, and the frame that
//! is chosen.

use crate::parts::{clock_ms, interrupted, steady, title_row, under_tabs, zone_name};
use crate::payload::{decoded, hex, how};
use crate::words::{Failed, tell};
use crate::{Page, Relay};
use relay_api::decode::*;
use relay_api::messages::Reading;
use relay_api::{Blob, ClusterId, Listen, LiveEvent, Time};
use sagui::prelude::*;
use sagui::system::{self, FilePicker};
use sagui_icons as icons;
use std::rc::Rc;

sagui_i18n::load! {
    en: "locales/calls/en.toml",
    pt_br: "locales/calls/pt-BR.toml",
}

/// Calls on the screen; the backend keeps as many.
const KEPT: usize = 500;

#[derive(Clone, Copy)]
struct Screen {
    relay: Relay,
    cluster: ClusterId,
    /// Newest first.
    calls: RwSignal<Vec<Call>>,
    selected: RwSignal<Option<String>>,
    frame: RwSignal<Option<usize>>,
    tab: RwSignal<usize>,
    recording: RwSignal<bool>,
    dropped: RwSignal<u64>,
    failed: RwSignal<Option<Failed>>,
    interrupted: RwSignal<bool>,
    importing: RwSignal<bool>,
}

impl Screen {
    fn receive(self, events: Batch<LiveEvent>) {
        let lost = events.dropped();
        if lost > 0 {
            self.dropped.update(|n| *n += lost);
        }
        let mut news = Vec::new();
        for event in events {
            match event {
                LiveEvent::Call(call) => news.push(call),
                LiveEvent::Dropped { count } => self.dropped.update(|n| *n += count),
                LiveEvent::Interrupted => self.interrupted.set(true),
                LiveEvent::Ended { error } => {
                    self.failed.set(error.map(Failed));
                    self.recording.set(false);
                }
                _ => {}
            }
        }
        if !news.is_empty() {
            self.calls.update(|calls| merge(calls, news));
        }
    }
}

/// Puts news where the call is, or a new call first.
fn merge(calls: &mut Vec<Call>, news: Vec<Call>) {
    for call in news {
        match calls.iter_mut().find(|c| c.id == call.id) {
            Some(known) => *known = call,
            None => calls.insert(0, call),
        }
    }
    calls.truncate(KEPT);
}

pub fn screen(relay: Relay, cluster: ClusterId, call: Option<String>) -> impl View {
    let t = translations().page;
    let screen = Screen {
        relay,
        cluster,
        calls: signal(Vec::new()),
        selected: signal(call),
        frame: signal(Some(0)),
        tab: signal(0),
        recording: signal(false),
        dropped: signal(0),
        failed: signal(None),
        interrupted: signal(false),
        importing: signal(false),
    };
    relay.keep_address(cluster, move || Page::Calls(screen.selected.get()));
    let list = load(move || {
        relay.call(CallList {
            cluster,
            search: String::new(),
            limit: KEPT as u32,
        })
    });
    Effect::new(move || {
        if let Some(mut all) = list.value() {
            screen.calls.update(|calls| {
                all.reverse();
                merge(calls, all);
            });
        }
    });
    Effect::new(move || {
        if let Some(error) = list.error_as::<Failed>() {
            screen.failed.set(Some((*error).clone()));
        }
    });
    // Listening lasts as long as this view, which is while recording is on.
    let listener = dyn_view(
        move || screen.recording.get(),
        move |&on| {
            if on {
                relay.listen(Listen::Calls { cluster }, 2000, move |events| {
                    screen.receive(events)
                });
            }
            col![]
        },
    );
    let split = master_detail(
        Binding::new(
            move || screen.selected.with(Option::is_some),
            move |open: bool| {
                if !open {
                    screen.selected.set(None);
                }
            },
        ),
        call_list(screen),
        detail_of(screen),
    )
    .empty(empty_state(t.choose))
    .min_list(240.0)
    .min_detail(380.0)
    .label(t.calls);
    let content = dock![
        header(screen).dock_top(),
        notices(screen).dock_top(),
        listener.dock_bottom(),
        failed(screen).dock_bottom(),
        card(split).padding(Insets::uniform(1.0)),
    ]
    .spacing(12)
    .padding(Insets::uniform_xy(16.0, 16.0));
    stack![content, import_dialog(screen)]
}

fn header(screen: Screen) -> impl View {
    let t = translations().page;
    let title = move || {
        row![
            text(t.title).title(),
            show(screen.recording, badge(t.recording).danger()),
        ]
        .gap(10)
        .align(Alignment::Center)
    };
    let clear = task(move |()| {
        let cluster = screen.cluster;
        screen.relay.call(CallsClear { cluster })
    })
    .on_success(move |()| {
        screen.selected.set(None);
        screen.calls.set(Vec::new());
    })
    .on_error(move |message| {
        screen.relay.toasts.danger(message);
    });
    let actions = move || {
        let record = either(
            move || screen.recording.get(),
            button(t.stop)
                .icon(icons::SQUARE)
                .on_click(move || screen.recording.set(false)),
            button(t.start)
                .icon(icons::PLAY)
                .primary()
                .on_click(move || {
                    screen.failed.set(None);
                    screen.interrupted.set(false);
                    screen.recording.set(true);
                }),
        );
        wrap_panel((
            record,
            button(t.import)
                .icon(icons::UPLOAD)
                .on_click(move || screen.importing.set(true)),
            button(t.profiles)
                .icon(icons::WORKFLOW)
                .quiet()
                .on_click(move || screen.relay.open(screen.cluster, Page::Profiles)),
            button(t.clear)
                .icon(icons::TRASH_2)
                .quiet()
                .on_click(move || clear.run(())),
        ))
        .spacing_xy(8.0, 8.0)
    };
    title_row(700.0, title, actions)
}

/// Why there is nothing new, below the list so that nothing moves.
fn failed(screen: Screen) -> impl View {
    dyn_view(
        move || screen.failed.get().map(|e| e.to_string()),
        |failed| match failed {
            Some(error) => info_bar(error.clone())
                .title(translations().page.ended)
                .danger()
                .boxed(),
            None => col![].boxed(),
        },
    )
}

fn notices(screen: Screen) -> impl View {
    let t = translations().page;
    let dropped = memo(move || screen.dropped.get());
    col![
        text(t.notice).caption().muted().wrap(),
        interrupted(screen.interrupted),
        dyn_view(
            move || dropped.get(),
            |&count| match count {
                0 => col![].boxed(),
                count => info_bar(translations().page.dropped(sagui_i18n::grouped(count)))
                    .warning()
                    .boxed(),
            },
        ),
    ]
    .gap(8)
    .stretch()
}

fn outcome_text(outcome: &Outcome) -> String {
    let t = translations().page;
    match outcome {
        Outcome::Running => t.open.get(),
        Outcome::Ok => t.ok.get(),
        Outcome::Error { code, .. } => t.error(*code).get(),
        Outcome::Gap => t.gap.get(),
        Outcome::NoReply => t.no_reply.get(),
    }
}

fn tone(outcome: &Outcome) -> BadgeTone {
    match outcome {
        Outcome::Running => BadgeTone::Accent,
        Outcome::Ok => BadgeTone::Success,
        Outcome::Error { .. } | Outcome::Gap => BadgeTone::Danger,
        Outcome::NoReply => BadgeTone::Warning,
    }
}

fn name_of(call: &Call) -> String {
    match &call.method {
        Some(method) => method
            .path
            .rsplit('.')
            .next()
            .unwrap_or(&method.path)
            .to_owned(),
        None => call.subject.clone(),
    }
}

fn duration_of(call: &Call) -> String {
    match call.duration_ms {
        Some(ms) if ms >= 1000.0 => format!("{:.2} s", ms / 1000.0),
        Some(ms) if ms >= 10.0 => format!("{ms:.0} ms"),
        Some(ms) => format!("{ms:.1} ms"),
        None => "—".to_owned(),
    }
}

/// The time of day with its zone.
fn clock(time: Time) -> String {
    format!("{} {}", clock_ms(time), zone_name(time))
}

fn call_list(screen: Screen) -> impl View {
    let t = translations().page;
    let query = signal(String::new());
    let selected = Binding::new(
        move || screen.selected.get(),
        move |id: Option<String>| {
            if id != screen.selected.get_untracked() {
                screen.frame.set(Some(0));
                screen.selected.set(id);
            }
        },
    );
    let rows = list(screen.calls, |c: &Call| c.id.clone())
        .format_label(|c| {
            format!(
                "{}, {}, {}, {}, {}, {}",
                name_of(c),
                outcome_text(&c.outcome),
                c.caller.as_deref().unwrap_or_default(),
                duration_of(c),
                c.id,
                c.subject,
            )
        })
        .item(|row: Row<Call>| {
            let value = move |f: fn(&Call) -> String| move || row.try_with(f).unwrap_or_default();
            let outcome = move || row.try_with(|c| c.outcome.clone());
            col![
                dock![
                    dyn_view(outcome, |outcome| match outcome {
                        Some(o) => badge(outcome_text(o)).tone(tone(o)).boxed(),
                        None => col![].boxed(),
                    })
                    .dock_right(),
                    text(value(name_of))
                        .bold()
                        .trimming(TextTrimming::CharacterEllipsis),
                ]
                .spacing(8),
                dock![
                    text(value(duration_of)).caption().muted().dock_right(),
                    text(value(|c| match &c.caller {
                        Some(caller) => translations().page.caller(caller.clone()).get(),
                        None => c.id.clone(),
                    }))
                    .caption()
                    .muted()
                    .trimming(TextTrimming::CharacterEllipsis),
                ],
                text(value(|c| clock(c.at))).caption().muted().monospace(),
            ]
            .gap(2)
            .stretch()
            .padding(Insets::uniform_xy(8.0, 8.0))
        })
        .row_height(|_| 76.0)
        .separators()
        .filter_text(query)
        .empty(move || {
            if screen.calls.with(Vec::is_empty) {
                empty_state(t.empty_title).description(t.empty_line).boxed()
            } else {
                empty_state(t.no_match).boxed()
            }
        })
        .selected(selected)
        .frameless()
        .accessible_label(t.calls);
    dock![
        text_input(query)
            .icon(icons::SEARCH)
            .placeholder(t.filter)
            .accessible_label(t.filter)
            .margin(Insets::uniform(10.0))
            .dock_top(),
        rows
    ]
}

fn detail_of(screen: Screen) -> impl View {
    // The chosen call as the list has it; news of it ask for its frames again.
    let call = memo(move || {
        let id = screen.selected.get()?;
        screen
            .calls
            .with(|all| all.iter().find(|c| c.id == id).cloned())
    });
    let frames = load(move || {
        let id = call.with(|c| {
            c.as_ref()
                .map(|c| (c.id.clone(), c.frames, c.outcome.clone()))
        });
        let answer = id.map(|(id, ..)| {
            let cluster = screen.cluster;
            let question = CallFrames {
                cluster,
                id: id.clone(),
            };
            (call.get_untracked(), screen.relay.call(question))
        });
        async move {
            match answer {
                Some((call, answer)) => answer.await.map(|frames| call.map(|call| (call, frames))),
                None => Ok(None),
            }
        }
    });
    steady(
        frames,
        frames.view(move |found: Option<(Call, Vec<Frame>)>| match found {
            Some((call, frames)) => call_view(screen, call, frames).boxed(),
            None => {
                let t = translations().page;
                let gone = screen.selected.get_untracked().is_some();
                empty_state(if gone { t.gone } else { t.choose }).boxed()
            }
        }),
    )
}

fn call_view(screen: Screen, call: Call, frames: Vec<Frame>) -> impl View {
    let t = translations().page;
    let frames = Rc::new(frames);
    let title = call
        .method
        .as_ref()
        .map_or_else(|| t.unknown_method.get(), |m| m.path.clone());
    let (outcome, name) = (call.outcome.clone(), title);
    let heading = move || {
        row![
            text(name.clone()).heading().wrap(),
            badge(outcome_text(&outcome)).tone(tone(&outcome)),
        ]
        .gap(10)
        .align(Alignment::Center)
    };
    let meta = format!(
        "{} · {} · {} · {}",
        call.id,
        duration_of(&call),
        t.frames(call.frames).get(),
        clock(call.at)
    );
    let mut head: Vec<AnyView> = vec![
        title_row(440.0, heading, move || {
            text(meta.clone()).caption().muted().wrap()
        })
        .boxed(),
        text(call.subject.clone())
            .monospace()
            .muted()
            .wrap()
            .boxed(),
    ];
    if let Some((frame, expected)) = frames.iter().find_map(|f| Some((f, f.expected?))) {
        let direction = match frame.direction {
            Direction::Up => t.up.get(),
            Direction::Down => t.down.get(),
        };
        let line = t.missing(expected, frame.seq.unwrap_or_default(), direction);
        head.push(info_bar(line).title(t.missing_title).danger().boxed());
    }
    match &call.outcome {
        Outcome::Error { code, text: said } => {
            let line = format!("{} {said}", t.error(*code).get());
            head.push(info_bar(line).title(t.error_title).danger().boxed());
        }
        Outcome::NoReply => head.push(info_bar(t.no_reply_line).warning().boxed()),
        _ => {}
    }
    if (frames.len() as u64) < u64::from(call.frames) {
        let line = t.frames_cut(frames.len(), call.frames);
        head.push(info_bar(line).warning().boxed());
    }
    let shown = frames.clone();
    let chosen = dyn_view(
        move || screen.frame.get(),
        move |&index| match index.and_then(|i| shown.get(i)) {
            Some(frame) => frame_view(screen, frame).boxed(),
            None => col![].boxed(),
        },
    );
    scroll_viewer(
        col![
            column(head).gap(8).stretch(),
            frame_table(screen, &frames),
            chosen,
        ]
        .gap(12)
        .stretch()
        .padding(Insets::uniform(16.0)),
    )
}

fn type_of(frame: &Frame) -> String {
    let name = match &frame.payload.read {
        Reading::Protobuf { type_name, .. } => type_name,
        Reading::Failed {
            type_name: Some(name),
            ..
        } => name,
        Reading::Json { .. } => return "JSON".to_owned(),
        _ => return String::new(),
    };
    name.rsplit('.').next().unwrap_or(name).to_owned()
}

fn kind_word(kind: FrameKind) -> &'static str {
    // Words of the protocol, which are not translated.
    match kind {
        FrameKind::Request => "request",
        FrameKind::Reply => "reply",
        FrameKind::Open => "open",
        FrameKind::Ack => "ack",
        FrameKind::Data => "data",
        FrameKind::Control => "control",
        FrameKind::Unknown => "?",
    }
}

fn sequence_of(frame: &Frame) -> String {
    match frame.seq {
        Some(first) if frame.count > 1 => {
            format!("#{first}–{}", first + u64::from(frame.count) - 1)
        }
        Some(first) => format!("#{first}"),
        None => "—".to_owned(),
    }
}

/// The frames in the order of time. A narrow table leaves out what the chosen
/// frame shows anyway.
fn frame_table(screen: Screen, frames: &[Frame]) -> impl View + use<> {
    let t = translations().page;
    type Item = (usize, Frame);
    let rows: Vec<Item> = frames.iter().cloned().enumerate().collect();
    let way = |d: Direction| match d {
        Direction::Up => translations().page.up.get(),
        Direction::Down => translations().page.down.get(),
    };
    let columns = vec![
        Column::computed(t.time, |(_, f): &Item| format!("+{:.0} ms", f.after_ms))
            .id("time")
            .width(78.0),
        Column::computed(t.direction, move |(_, f): &Item| {
            let arrow = match f.direction {
                Direction::Up => "↑",
                Direction::Down => "↓",
            };
            format!("{arrow} {}", way(f.direction))
        })
        .id("direction")
        .width(84.0),
        Column::computed(t.kind, |(_, f): &Item| {
            let count = match f.count {
                1 => String::new(),
                n => format!(" ×{n}"),
            };
            format!("{}{count}  {}", kind_word(f.kind), type_of(f))
        })
        .id("kind")
        .flex(1.0)
        .min_width(120.0),
        Column::computed(t.sequence, |(_, f): &Item| sequence_of(f))
            .id("sequence")
            .width(64.0)
            .hide_below(360),
        Column::computed(t.size, |(_, f): &Item| {
            translations().page.bytes(f.payload.size).get()
        })
        .id("size")
        .width(72.0)
        .hide_below(520),
    ];
    table(signal(rows), |(i, _): &Item| *i)
        .columns(columns)
        .format_label(move |(_, f)| {
            format!(
                "+{:.0} ms, {}, {} {}, {}",
                f.after_ms,
                way(f.direction),
                kind_word(f.kind),
                type_of(f),
                sequence_of(f)
            )
        })
        .row_tone(|(_, f)| f.expected.map(|_| BadgeTone::Danger))
        .selected(screen.frame)
        .row_height(36.0)
        .row_lines()
        .max_rows(8)
        .accessible_label(t.frame_list)
}

fn frame_view(screen: Screen, frame: &Frame) -> impl View + use<> {
    let t = translations().page;
    let headers: AnyView = if frame.headers.is_empty() {
        text(t.no_headers).muted().boxed()
    } else {
        let items: Vec<_> = frame
            .headers
            .iter()
            .map(|(name, value)| detail(name.clone(), value.clone()).monospace().copyable())
            .collect();
        details().items(items).lines().boxed()
    };
    let tabs = tab_control(
        screen.tab,
        vec![
            tab_item(t.decoded, under_tabs(decoded(&frame.payload))),
            tab_item(t.headers, under_tabs(headers)),
            tab_item(t.hex, under_tabs(hex(&frame.payload))),
            tab_item(t.resolution, under_tabs(how(&frame.payload.steps))),
        ],
    )
    .accessible_label(t.payload);
    col![text(frame.subject.clone()).monospace().wrap(), tabs]
        .gap(8)
        .stretch()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let (pairs, rest) = digits.as_chunks::<2>();
    let digit = |b: u8| (b as char).to_digit(16);
    pairs
        .iter()
        .map(|[a, b]| Some((digit(*a)? * 16 + digit(*b)?) as u8))
        .collect::<Option<Vec<u8>>>()
        .filter(|_| rest.is_empty())
}

/// Reads a capture: a list of frames, or an object with `frames` and perhaps
/// `replyTo` for the first one.
fn read_capture(json: &str) -> Result<Vec<CapturedFrame>, String> {
    use serde_json::Value;
    let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let list = value
        .get("frames")
        .unwrap_or(&value)
        .as_array()
        .ok_or("frames")?;
    let text = |v: &Value, name: &str| v.get(name).and_then(Value::as_str).map(str::to_owned);
    let mut frames = Vec::new();
    for (i, frame) in list.iter().enumerate() {
        let wrong = |what: &str| format!("frame {}: {what}", i + 1);
        let after_ms = frame
            .get("after_ms")
            .or_else(|| frame.get("ms"))
            .and_then(Value::as_f64)
            .ok_or_else(|| wrong("after_ms"))?;
        let headers = match frame.get("headers") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(name, value)| {
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    (name.clone(), value)
                })
                .collect(),
            Some(pairs) => serde_json::from_value(pairs.clone()).map_err(|_| wrong("headers"))?,
        };
        let body = match (text(frame, "hex"), frame.get("body")) {
            (Some(hex), _) => Blob(unhex(&hex).ok_or_else(|| wrong("hex"))?),
            (None, Some(body)) => {
                serde_json::from_value(body.clone()).map_err(|_| wrong("body"))?
            }
            (None, None) => Blob::default(),
        };
        frames.push(CapturedFrame {
            after_ms,
            subject: text(frame, "subject").ok_or_else(|| wrong("subject"))?,
            reply: text(frame, "reply"),
            headers,
            body,
        });
    }
    if let (Some(first), Some(reply)) = (frames.first_mut(), text(&value, "replyTo")) {
        first.reply.get_or_insert(reply);
    }
    Ok(frames)
}

fn import_dialog(screen: Screen) -> impl View {
    let t = translations().page;
    let failed = signal(None::<Failed>);
    let json = signal(String::new());
    let refresh = task(move |()| {
        screen.relay.call(CallList {
            cluster: screen.cluster,
            search: String::new(),
            limit: KEPT as u32,
        })
    })
    .on_success(move |mut all: Vec<Call>| {
        all.reverse();
        screen.calls.update(|calls| merge(calls, all));
    });
    let add = task(move |frames: Vec<CapturedFrame>| {
        let cluster = screen.cluster;
        screen.relay.call(CallImport { cluster, frames })
    })
    .on_success(move |id: String| {
        screen.importing.set(false);
        screen.frame.set(Some(0));
        screen.selected.set(Some(id));
        refresh.run(());
    });
    let add = tell(add, failed);
    dialog(screen.importing, move || {
        failed.set(None);
        let choose = move || {
            let picker = FilePicker::new().kinds([".json"]);
            let done = move |files: Vec<system::PickedFile>| {
                let text = files.first().and_then(|f| f.read().ok());
                if let Some(text) = text.and_then(|b| String::from_utf8(b).ok()) {
                    json.set(text);
                }
            };
            if let Err(error) = system::pick_files(picker, done) {
                failed.set(Some(Failed::because(error.to_string())));
            }
        };
        let accept = move || match read_capture(&json.get_untracked()) {
            Ok(frames) => {
                failed.set(None);
                add.run(frames);
            }
            Err(error) => failed.set(Some(Failed::because(t.bad_json(error).get()))),
        };
        let error = dyn_view(
            move || failed.get().map(|e| e.to_string()),
            |error| match error {
                Some(error) => info_bar(error.clone()).danger().boxed(),
                None => col![].boxed(),
            },
        );
        col![
            text(t.import_line).wrap(),
            code_box(json)
                .language(syntax::JSON)
                .label(t.json_field)
                .rows(8, 14),
            error,
            dialog_buttons((
                button(t.choose_file).on_click(choose),
                button(t.cancel).on_click(move || screen.importing.set(false)),
                button(t.add)
                    .primary()
                    .busy(move || add.busy())
                    .on_click(accept),
            )),
        ]
        .gap(12)
        .stretch()
    })
    .title(t.import_title)
    .width(640.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_is_read_in_both_shapes() {
        let frames = read_capture(
            r#"{"replyTo":"_INBOX.a","frames":[
                {"ms":0,"subject":"rpc.x","headers":{"Rpc-Id":"1"},"hex":"0a 01 61"},
                {"after_ms":2,"subject":"_INBOX.a","headers":[["A","b"]],"body":"CgFh"}]}"#,
        )
        .unwrap();
        assert_eq!(frames[0].reply.as_deref(), Some("_INBOX.a"));
        assert_eq!(frames[0].body, frames[1].body);
        assert_eq!(frames[1].headers, [("A".to_owned(), "b".to_owned())]);
        let error = read_capture(r#"[{"ms":0,"subject":"a","hex":"0"}]"#).unwrap_err();
        assert_eq!(error, "frame 1: hex");
        assert!(read_capture("{}").is_err());
    }
}
