//! The messages a stream keeps: the list left, the message right.

use crate::pages::streams::{ago, bytes, confirm, count, gone, kept, maybe, utc};
use crate::parts::trail;
use crate::payload::payload_view;
use crate::{Page, Relay, Route};
use relay_api::jetstream::*;
use relay_api::messages::{Payload, Reading};
use relay_api::{ClusterId, Level, Time};
use sagui::prelude::*;
use sagui_icons as icons;
use std::time::Duration;

sagui_i18n::load! {
    en: "locales/messages/en.toml",
    pt_br: "locales/messages/pt-BR.toml",
}

/// Rows of one question, and how many messages it may look at.
const ROWS: u32 = 100;
const SCAN: u32 = 5000;

/// `2026-12-27 10:30` or with seconds, as UTC.
fn parse_time(text: &str) -> Option<Time> {
    let mut parts = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty());
    let mut next = || parts.next().and_then(|p| p.parse::<i64>().ok());
    let (year, month, day) = (next()?, next()?, next()?);
    let (hour, minute, second) = (
        next().unwrap_or(0),
        next().unwrap_or(0),
        next().unwrap_or(0),
    );
    let in_range = (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    if !in_range {
        return None;
    }
    // A date to days, after Howard Hinnant's `days_from_civil`.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = of_era * 365 + of_era / 4 - of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(Time(
        (days * 86_400 + hour * 3600 + minute * 60 + second) * 1000,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Newest,
    Oldest,
    Sequence,
    Time,
}

/// What the list shows.
#[derive(Debug, Clone, PartialEq)]
struct Query {
    subject: Option<String>,
    search: String,
    from: From,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Found {
    rows: Vec<MessageRow>,
    scanned: u64,
    scanned_bytes: u64,
    next: Option<From>,
}

/// The filters, the answers so far and the question on its way.
#[derive(Clone, Copy)]
struct Browser {
    query: RwSignal<Query>,
    found: RwSignal<Found>,
    /// The number of the question, and where it starts. `None` when nothing is asked.
    asked: RwSignal<Option<(u32, From)>>,
    number: RwSignal<u32>,
    /// The last sequence of the stream when the list began, to count what came since.
    anchor: RwSignal<Option<u64>>,
}

impl Browser {
    fn new() -> Self {
        Self {
            query: signal(Query {
                subject: None,
                search: String::new(),
                from: From::Newest,
            }),
            found: signal(Found::default()),
            asked: signal(Some((0, From::Newest))),
            number: signal(0),
            anchor: signal(None),
        }
    }

    fn ask(self, from: From) {
        self.number.update(|n| *n += 1);
        self.asked.set(Some((self.number.get_untracked(), from)));
    }

    fn restart(self, query: Query) {
        batch(|| {
            self.found.set(Found::default());
            self.anchor.set(None);
            let from = query.from;
            self.query.set(query);
            self.ask(from);
        });
    }
}

pub(crate) fn screen(
    relay: Relay,
    cluster: ClusterId,
    stream: String,
    seq: Option<u64>,
) -> impl View {
    let t = translations().page;
    let name = signal(stream.clone());
    let info = load(move || {
        let stream = name.get();
        maybe(relay.call(StreamGet { cluster, stream }))
    })
    .every(Duration::from_secs(3));
    let missing = memo(move || matches!(info.value(), Some(None)));

    let browser = Browser::new();
    let answer = load(move || {
        let asked = browser.asked.get();
        let query = browser.query.get_untracked();
        let answer = asked.map(|(number, from)| {
            let answer = relay.call(MessageList {
                cluster,
                stream: name.get_untracked(),
                from,
                subject: query.subject.clone(),
                search: query.search.clone(),
                limit: ROWS,
                scan_limit: SCAN,
            });
            (number, answer)
        });
        async move {
            match answer {
                Some((number, answer)) => answer.await.map(|page| Some((number, page))),
                None => Ok(None),
            }
        }
    });
    Effect::new(move || {
        let Some(Some((number, page))) = answer.value() else {
            return;
        };
        if browser.asked.get_untracked().map(|(n, _)| n) != Some(number) {
            return;
        }
        browser.found.update(|found| {
            // A key twice would end the program, whatever a server answers.
            for row in page.rows {
                if !found.rows.iter().rev().any(|r| r.seq == row.seq) {
                    found.rows.push(row);
                }
            }
            found.scanned += page.scanned;
            found.scanned_bytes += page.scanned_bytes;
            found.next = page.next;
        });
        browser.asked.set(None);
    });
    // The count of new messages starts where the stream ended when the list began.
    Effect::new(move || {
        let Some(Some(stream)) = info.value() else {
            return;
        };
        if browser.anchor.get().is_none() && browser.asked.get().is_none() {
            let top = browser
                .found
                .with_untracked(|f| f.rows.first().map(|r| r.seq));
            browser
                .anchor
                .set(Some(stream.last_seq.max(top.unwrap_or(0))));
        }
    });
    let new = memo(move || {
        let last = info.value().flatten().map_or(0, |s| s.last_seq);
        match (browser.anchor.get(), browser.query.with(|q| q.from)) {
            (Some(anchor), From::Newest) => last.saturating_sub(anchor),
            _ => 0,
        }
    });

    // `picked` is the selection of the list, which forgets rows that leave it;
    // `chosen` is the message on show, which may come from the address.
    let chosen = signal(seq);
    let picked = signal(seq);
    Effect::new(move || {
        if let Some(seq) = picked.get() {
            chosen.set_if_changed(Some(seq));
        }
    });
    let deleting = signal(false);
    let erase = signal(false);

    let detail = dyn_view(
        move || chosen.get(),
        move |seq| match *seq {
            Some(seq) => message(relay, cluster, name, seq, deleting).boxed(),
            None => empty_state(t.choose).boxed(),
        },
    );
    let browse = master_detail(
        Binding::new(
            move || chosen.get().is_some(),
            move |open: bool| {
                if !open {
                    picked.set(None);
                    chosen.set(None);
                }
            },
        ),
        list_pane(relay, browser, picked, new),
        detail,
    )
    .empty(empty_state(t.choose).icon(icons::MESSAGES_SQUARE))
    .list_width(signal(380.0))
    .min_list(280.0)
    .min_detail(360.0)
    .label(t.list);

    let head = {
        let stream = stream.clone();
        border(
            col![
                trail(
                    relay,
                    t.all,
                    Route::Cluster(cluster, Page::Streams),
                    stream.clone(),
                ),
                row![
                    text(t.title).heading(),
                    button(stream.clone())
                        .link()
                        .on_click(move || relay.open(cluster, Page::Stream(stream.clone()))),
                ]
                .gap(10)
                .align(Alignment::Center),
            ]
            .gap(6),
        )
        .padding(Insets::uniform_xy(16.0, 10.0))
    };
    let toasts = relay.toasts;
    let remove = confirm(
        deleting,
        translations().delete.title,
        translations().delete.go,
        move || {
            erase.set(false);
            let seq = chosen.get_untracked().unwrap_or(0);
            col![
                text(translations().delete.text(count(relay, seq)).get()).wrap(),
                checkbox(translations().delete.erase, erase),
            ]
            .gap(12)
            .stretch()
        },
        || true,
        move || {
            task(move |()| {
                let seq = chosen.get_untracked().unwrap_or(0);
                let answer = relay.call(MessageDelete {
                    cluster,
                    stream: name.get_untracked(),
                    seq,
                    erase: erase.get_untracked(),
                });
                async move { answer.await.map(|()| seq) }
            })
            .on_success(move |seq| {
                deleting.set(false);
                browser
                    .found
                    .update(|f| f.rows.retain(|row| row.seq != seq));
                batch(|| {
                    picked.set(None);
                    chosen.set(None);
                });
                toasts.success(translations().message.deleted.get());
            })
        },
    );
    let back = move || relay.open(cluster, Page::Streams);
    let body = either(
        missing,
        gone(t.gone, t.back, back),
        dock![head.dock_top(), answer_errors(answer).dock_bottom(), browse],
    );
    stack![kept(info, body), remove]
}

/// A question that failed stays on screen until it is asked again.
fn answer_errors(answer: Load<Option<(u32, MessagePage)>>) -> impl View {
    dyn_view(
        move || answer.error(),
        move |error: &Option<String>| match error {
            None => spacer().boxed(),
            Some(error) => border(
                info_bar(error.clone())
                    .danger()
                    .action(button(translations().page.apply).on_click(move || answer.retry())),
            )
            .padding(Insets::uniform(12.0))
            .boxed(),
        },
    )
}

fn filters(browser: Browser) -> impl View {
    let t = translations().filter;
    let subject = signal(String::new());
    let words = signal(String::new());
    let start = signal(Start::Newest);
    let sequence = signal(None::<u64>);
    let time = signal(String::new());
    let apply = move || {
        let from = match start.get_untracked() {
            Start::Newest => From::Newest,
            Start::Oldest => From::Sequence { seq: 0 },
            Start::Sequence => From::Sequence {
                seq: sequence.get_untracked().unwrap_or(0),
            },
            Start::Time => match parse_time(&time.get_untracked()) {
                Some(time) => From::Time { time },
                None => return,
            },
        };
        let subject = subject.get_untracked().trim().to_owned();
        browser.restart(Query {
            subject: (!subject.is_empty()).then_some(subject),
            search: words.get_untracked().trim().to_owned(),
            from,
        });
    };
    form![
        text_input(subject)
            .label(t.subject)
            .placeholder(t.subject_hint),
        text_input(words).label(t.words).icon(icons::SEARCH),
        col![
            text(t.start),
            segmented(
                [Start::Newest, Start::Oldest, Start::Sequence, Start::Time],
                start
            )
            .format_label(move |s| match s {
                Start::Newest => t.newest.get(),
                Start::Oldest => t.oldest.get(),
                Start::Sequence => t.sequence.get(),
                Start::Time => t.time.get(),
            })
            .accessible_label(t.start),
        ]
        .gap(4)
        .stretch(),
        show(
            move || start.get() == Start::Sequence,
            number_input(sequence).label(t.sequence_label)
        ),
        show(
            move || start.get() == Start::Time,
            text_input(time)
                .label(t.time_label)
                .placeholder(t.time_hint)
                .validate(move |text| match parse_time(text) {
                    Some(_) => Ok(()),
                    None => Err(translations().filter.bad_time.get()),
                })
        ),
        submit_button(translations().page.apply),
    ]
    .on_submit(apply)
}

fn list_pane(
    relay: Relay,
    browser: Browser,
    picked: RwSignal<Option<u64>>,
    new: Memo<u64>,
) -> impl View {
    let t = translations().page;
    let rows = signal(Vec::<MessageRow>::new());
    Effect::new(move || {
        rows.set_if_changed(browser.found.with(|f| f.rows.clone()));
    });
    let busy = memo(move || browser.asked.with(Option::is_some));
    let searching = memo(move || browser.query.with(|q| !q.search.is_empty()));
    let list = list(rows, |m: &MessageRow| m.seq)
        .format_label(|m| format!("{}, #{}", m.subject, m.seq))
        .item(move |row: Row<MessageRow>| {
            col![
                text(move || row.try_with(|m| m.subject.clone()).unwrap_or_default())
                    .monospace()
                    .trimming(TextTrimming::MiddleEllipsis),
                text(move || {
                    row.try_with(|m| {
                        format!(
                            "#{} · {} · {} · {}",
                            count(relay, m.seq),
                            ago(Some(m.at)),
                            bytes(relay, m.size),
                            m.format
                        )
                    })
                    .unwrap_or_default()
                })
                .caption()
                .muted()
                .trimming(TextTrimming::CharacterEllipsis),
                text(move || row.try_with(|m| m.preview.clone()).unwrap_or_default())
                    .caption()
                    .trimming(TextTrimming::CharacterEllipsis),
            ]
            .gap(2)
            .stretch()
            .padding(Insets::uniform_xy(8.0, 6.0))
        })
        .row_height(|_| 68.0)
        .separators()
        .empty(move || {
            dyn_view(
                move || (busy.get(), searching.get()),
                move |&(busy, searching)| {
                    empty_state(if busy {
                        t.looking
                    } else if searching {
                        t.empty_search
                    } else {
                        t.empty
                    })
                    .boxed()
                },
            )
        })
        .selected(picked)
        .frameless()
        .accessible_label(t.list);
    let status = text(move || {
        browser.found.with(|f| {
            t.scanned(
                count(relay, f.scanned),
                bytes(relay, f.scanned_bytes),
                count(relay, f.rows.len() as u64),
            )
            .get()
        })
    })
    .caption()
    .muted()
    .wrap();
    let more = memo(move || browser.found.with(|f| f.next.is_some()));
    let footer = border(
        col![
            status,
            wrap_panel((
                show(
                    busy,
                    button(t.cancel).on_click(move || browser.asked.set(None)),
                ),
                show(
                    move || !busy.get() && more.get(),
                    button(move || {
                        if searching.get() {
                            t.search_on.get()
                        } else {
                            t.older.get()
                        }
                    })
                    .on_click(move || {
                        if let Some(next) = browser.found.with_untracked(|f| f.next) {
                            browser.ask(next);
                        }
                    }),
                ),
                show(
                    move || new.get() > 0,
                    button(move || t.new(count(relay, new.get())).get())
                        .primary()
                        .on_click(move || {
                            let query = browser.query.get_untracked();
                            browser.restart(query);
                        }),
                ),
            ))
            .gap(8),
        ]
        .gap(6)
        .stretch(),
    )
    .padding(Insets::uniform(12.0));
    dock![
        border(filters(browser))
            .padding(Insets::uniform(12.0))
            .dock_top(),
        footer.dock_bottom(),
        list,
    ]
}

/// The text of a body as one would paste it.
fn body_text(payload: &Payload) -> String {
    match &payload.read {
        Reading::Json { text } | Reading::Text { text } => text.clone(),
        Reading::Protobuf { messages, .. } => messages.join("\n"),
        _ => String::from_utf8_lossy(&payload.bytes.0).into_owned(),
    }
}

fn message(
    relay: Relay,
    cluster: ClusterId,
    name: RwSignal<String>,
    seq: u64,
    deleting: RwSignal<bool>,
) -> impl View {
    let t = translations().message;
    let data = load(move || {
        maybe(relay.call(MessageGet {
            cluster,
            stream: name.get_untracked(),
            seq,
        }))
    });
    let toasts = relay.toasts;
    let download = task(move |()| {
        relay.call(MessageBody {
            cluster,
            stream: name.get_untracked(),
            seq,
        })
    })
    .on_success(move |body| {
        let file = format!("{}-{seq}.bin", name.get_untracked());
        let done = move |result: Result<(), sagui::system::SystemError>| {
            if result.is_ok() {
                toasts.success(translations().message.saved.get());
            }
        };
        if let Err(error) =
            sagui::system::save_file(&file, "application/octet-stream", body.0, done)
        {
            toasts.danger(error.to_string());
        }
    })
    .on_error(move |error| {
        toasts.danger(error);
    });
    data.view(move |found: Option<StoredMessage>| {
        let Some(message) = found else {
            return empty_state(t.gone).boxed();
        };
        shown(relay, cluster, name, message, download, deleting).boxed()
    })
}

fn shown(
    relay: Relay,
    cluster: ClusterId,
    name: RwSignal<String>,
    message: StoredMessage,
    download: Action<(), relay_api::Blob>,
    deleting: RwSignal<bool>,
) -> impl View {
    let t = translations().message;
    let tab = signal(0_usize);
    let text_of_body = body_text(&message.payload);
    let cut = message.payload.is_cut();
    let headers: AnyView = if message.headers.is_empty() {
        text(t.no_headers).muted().boxed()
    } else {
        let lines: Vec<_> = message
            .headers
            .iter()
            .map(|(name, value)| {
                col![
                    text(name.clone()).bold(),
                    text(value.clone()).monospace().wrap().selectable(true),
                ]
                .gap(2)
                .stretch()
            })
            .collect();
        vstack(lines).gap(10).stretch().boxed()
    };
    let size = message.payload.size;
    let metadata = details()
        .item(detail(t.sequence, message.seq.to_string()))
        .item(detail(t.time, utc(message.at)))
        .item(detail(t.subject, message.subject.clone()).monospace())
        .item(detail(t.stream, name.get_untracked()))
        .item(detail(t.size, bytes(relay, size)))
        .lines();
    let under = |view: AnyView| border(view).padding(Insets::new(0.0, 12.0, 0.0, 0.0));
    let pages = vec![
        tab_item(
            t.body,
            under(
                col![
                    show(cut, info_bar(t.cut)),
                    payload_view(message.payload.clone()),
                ]
                .gap(8)
                .stretch()
                .boxed(),
            ),
        ),
        tab_item(t.headers, under(headers)).badge(message.headers.len().to_string()),
        tab_item(t.details, under(metadata.boxed())),
    ];
    let actions = wrap_panel((
        button(t.copy)
            .icon(icons::COPY)
            .on_click_with(move |cx| cx.clipboard_set(&text_of_body)),
        button(t.download)
            .icon(icons::DOWNLOAD)
            .busy(move || download.busy())
            .on_click(move || download.run(())),
        show(
            move || relay.may(cluster, Level::Manage),
            button(t.delete)
                .danger()
                .on_click(move || deleting.set(true)),
        ),
    ))
    .gap(8);
    scroll_viewer(
        col![
            text(message.subject.clone()).monospace().wrap(),
            text(format!("#{} · {}", message.seq, utc(message.at)))
                .muted()
                .wrap(),
            actions,
            tab_control(tab, pages),
        ]
        .gap(10)
        .stretch()
        .padding(Insets::uniform(16.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_time_comes_back_as_it_was() {
        let time = parse_time("2026-12-27 10:30").unwrap();
        assert_eq!(utc(time), "2026-12-27 10:30:00 UTC");
        assert_eq!(parse_time("1970-01-01 00:00:01"), Some(Time(1000)));
        assert_eq!(
            utc(parse_time("2024-02-29 23:59:59").unwrap()),
            "2024-02-29 23:59:59 UTC"
        );
        assert_eq!(parse_time("yesterday"), None);
        assert_eq!(parse_time("2026-13-01"), None);
    }
}
