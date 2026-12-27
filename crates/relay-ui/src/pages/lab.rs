//! The message lab: write a message, publish it or ask with it, and keep drafts.

use super::cli::{self, Sent, Shell};
use crate::Relay;
use crate::parts::{CARD_END, confirm, date_time, failure, inset, kept, page, panel, title_row};
use crate::payload::{Note, payload_view};
use relay_api::messages::{Reply, needs_manage, *};
use relay_api::{ApiError, ClusterId, Level};
use sagui::prelude::*;
use sagui_icons as icons;

sagui_i18n::load! {
    en: "locales/lab/en.toml",
    pt_br: "locales/lab/pt-BR.toml",
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum As {
    Auto,
    Text,
    Hex,
    Base64,
    Protobuf,
}

#[derive(Clone, PartialEq)]
struct Header {
    id: u64,
    name: String,
    value: String,
}

/// What came of the last message.
#[derive(Clone, PartialEq)]
enum Outcome {
    Published(Published),
    Answered(Reply),
    Failed(ApiError),
}

/// The draft that was loaded or saved last.
#[derive(Clone, PartialEq)]
struct Kept {
    id: i64,
    name: String,
    shared: bool,
    mine: bool,
}

/// What the parts of the page share.
#[derive(Clone, Copy)]
struct Lab {
    relay: Relay,
    cluster: ClusterId,
    subject: RwSignal<String>,
    headers: RwSignal<Vec<Header>>,
    next_header: RwSignal<u64>,
    body: RwSignal<String>,
    written: RwSignal<As>,
    type_name: RwSignal<String>,
    confirm: RwSignal<bool>,
    seconds: RwSignal<u32>,
    outcome: RwSignal<Option<Outcome>>,
    kept: RwSignal<Option<Kept>>,
    /// Whether the message was last sent as a request, which a draft remembers.
    as_request: RwSignal<bool>,
}

impl Lab {
    fn draft(self) -> Draft {
        let headers = self.headers.with_untracked(|all| {
            let used = all
                .iter()
                .filter(|h| !h.name.is_empty() || !h.value.is_empty());
            used.map(|h| (h.name.clone(), h.value.clone())).collect()
        });
        Draft {
            subject: self.subject.get_untracked().trim().to_owned(),
            headers,
            body: self.body.get_untracked(),
            encoding: match self.written.get_untracked() {
                As::Auto => Encoding::Auto,
                As::Text => Encoding::Text,
                As::Hex => Encoding::Hex,
                As::Base64 => Encoding::Base64,
                As::Protobuf => Encoding::Protobuf {
                    type_name: self.type_name.get_untracked().trim().to_owned(),
                },
            },
        }
    }

    fn add_header(self, name: String, value: String) {
        let id = self.next_header.get_untracked();
        self.next_header.set(id + 1);
        self.headers
            .update(|all| all.push(Header { id, name, value }));
    }

    /// Puts a draft into the editor.
    fn fill(self, draft: &Draft) {
        self.subject.set(draft.subject.clone());
        self.body.set(draft.body.clone());
        self.headers.set(Vec::new());
        for (name, value) in &draft.headers {
            self.add_header(name.clone(), value.clone());
        }
        self.written.set(match &draft.encoding {
            Encoding::Auto => As::Auto,
            Encoding::Text => As::Text,
            Encoding::Hex => As::Hex,
            Encoding::Base64 => As::Base64,
            Encoding::Protobuf { type_name } => {
                self.type_name.set(type_name.clone());
                As::Protobuf
            }
        });
    }

    fn load(self, saved: &SavedDraft) {
        self.fill(&saved.draft);
        let mine = self.relay.me.with_untracked(|me| {
            me.as_ref().is_some_and(|me| {
                me.user
                    .as_ref()
                    .is_none_or(|user| user.admin || saved.owner == Some(user.id))
            })
        });
        self.as_request.set(saved.request);
        self.kept.set(Some(Kept {
            id: saved.id,
            name: saved.name.clone(),
            shared: saved.shared,
            mine,
        }));
        self.outcome.set(None);
    }
}

pub(crate) fn screen(relay: Relay, cluster: ClusterId) -> impl View {
    let lab = Lab {
        relay,
        cluster,
        subject: signal(String::new()),
        headers: signal(Vec::new()),
        next_header: signal(0),
        body: signal(String::new()),
        written: signal(As::Auto),
        type_name: signal(String::new()),
        confirm: signal(false),
        seconds: signal(5),
        outcome: signal(None),
        kept: signal(None),
        as_request: signal(false),
    };
    // A message that was brought here from another page.
    let mut brought = None;
    if let Some((of, seed)) = relay.seed.get_untracked()
        && of == cluster
    {
        relay.seed.set(None);
        lab.fill(&seed.draft);
        brought = seed.note;
    }
    let drafts = load(move || relay.call(DraftList { cluster }));
    let title = move || {
        col![
            text(translations().title).title(),
            text(translations().subtitle).muted().wrap(),
        ]
        .gap(4)
    };

    let send = task(move |request: bool| {
        lab.as_request.set(request);
        let draft = lab.draft();
        let publish = (!request).then(|| {
            relay.call(Publish {
                cluster,
                draft: draft.clone(),
                confirm: lab.confirm.get_untracked(),
            })
        });
        let ask = request.then(|| {
            relay.call(Request {
                cluster,
                draft,
                timeout_ms: lab.seconds.get_untracked().saturating_mul(1000),
            })
        });
        async move {
            let outcome = match (publish, ask) {
                (Some(publish), _) => publish.await.map(Outcome::Published),
                (_, Some(ask)) => ask.await.map(Outcome::Answered),
                _ => unreachable!("one of the two"),
            };
            Ok::<_, String>(outcome.unwrap_or_else(Outcome::Failed))
        }
    })
    .on_success(move |outcome| lab.outcome.set(Some(outcome)));
    // Whether a request waits for the answer to "are you sure".
    let sure = signal(None::<bool>);
    let start = move |request: bool| {
        let production = relay.cluster(cluster).is_some_and(|c| c.production);
        if production {
            sure.set(Some(request));
        } else {
            lab.outcome.set(None);
            send.run(request);
        }
    };

    let commands = signal(false);
    let saving = signal(false);
    let deleting = signal(false);
    let publishes = memo(move || relay.may(cluster, Level::Publish));
    // The same rule as the backend's: it decides, this only says it beforehand.
    let manages = memo(move || {
        let headers = lab.headers.with(|all| {
            all.iter()
                .map(|h| (h.name.clone(), h.value.clone()))
                .collect::<Vec<_>>()
        });
        lab.subject.with(|s| needs_manage(s.trim(), &headers))
    });
    let may =
        memo(move || publishes.get() && (!manages.get() || relay.may(cluster, Level::Manage)));
    let empty = memo(move || lab.subject.with(|s| s.trim().is_empty()));
    let buttons = wrap_panel((
        button(translations().publish)
            .icon(icons::SEND)
            .primary()
            .enabled(move || may.get() && !empty.get())
            .busy(move || send.busy())
            .on_click(move || start(false)),
        button(translations().request)
            .icon(icons::ARROW_RIGHT_LEFT)
            .enabled(move || may.get() && !empty.get())
            .busy(move || send.busy())
            .on_click(move || start(true)),
        button(translations().save_draft)
            .icon(icons::SAVE)
            .on_click(move || saving.set(true)),
        button(translations().cli)
            .icon(icons::SQUARE_TERMINAL)
            .quiet()
            .enabled(move || !empty.get())
            .on_click(move || commands.set(true)),
    ))
    .spacing(8.0);

    let t = translations();
    let editor = card(
        col![
            show(
                move || lab.kept.with(Option::is_some),
                text(move || {
                    let name = lab.kept.with(|k| k.as_ref().map(|k| k.name.clone()));
                    translations().loaded(name.unwrap_or_default()).get()
                })
                .muted()
                .wrap()
            ),
            match brought {
                Some(Note::Unknown) => info_bar(t.brought_unknown).warning().boxed(),
                Some(Note::Batch) => info_bar(t.brought_batch).warning().boxed(),
                None => row![].boxed(),
            },
            text_input(lab.subject)
                .label(t.subject)
                .placeholder("orders.new"),
            headers_editor(lab),
            field(
                t.encoding,
                segmented(
                    [As::Auto, As::Text, As::Hex, As::Base64, As::Protobuf],
                    lab.written
                )
                .format_label(|w| {
                    let t = translations();
                    match w {
                        As::Auto => t.auto.get(),
                        As::Text => t.text.get(),
                        As::Hex => t.hex.get(),
                        As::Base64 => t.base64.get(),
                        As::Protobuf => t.protobuf.get(),
                    }
                })
            ),
            show(
                move || lab.written.get() == As::Protobuf,
                text_input(lab.type_name)
                    .label(t.type_name)
                    .placeholder("shop.v1.Orders")
            ),
            code_box(lab.body)
                .language(syntax::JSON)
                .accessible_label(t.body)
                .height(200.0),
            wrap_panel((
                checkbox(t.confirm, lab.confirm),
                numeric_up_down(lab.seconds)
                    .label(t.timeout)
                    .range(1, 120)
                    .width(220.0),
            ))
            .spacing(16.0),
            show(move || !publishes.get(), info_bar(t.cannot_send).warning()),
            show(
                move || publishes.get() && !may.get(),
                info_bar(t.needs_manage).warning()
            ),
            buttons,
        ]
        .gap(12)
        .stretch(),
    );

    let ask_first = Binding::new(
        move || sure.get().is_some(),
        move |open: bool| {
            if !open {
                sure.set(None);
            }
        },
    );
    stack![
        page(
            col![
                title_row(480.0, title, || row![]),
                editor,
                result(lab, memo(move || send.busy())),
                saved_drafts(lab, drafts),
            ]
            .gap(20)
            .stretch()
        ),
        dialog(ask_first, move || {
            let name = relay.cluster(cluster).map(|c| c.name).unwrap_or_default();
            let subject = lab.subject.get_untracked();
            let t = translations();
            col![
                text(t.production_line(name, subject)).wrap(),
                dialog_buttons((
                    button(t.cancel).on_click(move || sure.set(None)),
                    button(t.send).danger().on_click(move || {
                        if let Some(request) = sure.get_untracked() {
                            sure.set(None);
                            lab.outcome.set(None);
                            send.run(request);
                        }
                    }),
                )),
            ]
            .gap(14)
            .stretch()
        })
        .title(t.production_title),
        dialog(commands, move || command_view(lab))
            .title(t.cli_title)
            .width(640.0),
        dialog(saving, move || save_form(lab, drafts, saving, deleting))
            .title(t.save_draft)
            .width(440.0),
        confirm(
            deleting,
            t.delete_draft,
            t.delete,
            move || {
                let name = lab.kept.get_untracked().map(|k| k.name).unwrap_or_default();
                text(translations().delete_draft_line(name)).wrap()
            },
            || true,
            move || delete_draft(lab, drafts, deleting),
        ),
    ]
}

fn headers_editor(lab: Lab) -> impl View {
    let rows = for_each_keyed(
        move || {
            lab.headers
                .with(|all| all.iter().map(|h| h.id).collect::<Vec<_>>())
        },
        |id| *id,
        move |_, id| {
            let id = id.get_untracked();
            let part = move |read: fn(&Header) -> &String,
                             write: fn(&mut Header) -> &mut String| {
                Binding::new(
                    move || {
                        lab.headers.with(|all| {
                            let header = all.iter().find(|h| h.id == id);
                            header.map(|h| read(h).clone()).unwrap_or_default()
                        })
                    },
                    move |text: String| {
                        lab.headers.update(|all| {
                            if let Some(header) = all.iter_mut().find(|h| h.id == id) {
                                *write(header) = text;
                            }
                        });
                    },
                )
            };
            let t = translations();
            wrap_panel((
                text_input(part(|h| &h.name, |h| &mut h.name))
                    .placeholder(t.header_name)
                    .accessible_label(t.header_name)
                    .width(180.0),
                text_input(part(|h| &h.value, |h| &mut h.value))
                    .placeholder(t.header_value)
                    .accessible_label(t.header_value)
                    .width(240.0),
                icon_button(icons::X, t.remove_header)
                    .quiet()
                    .on_click(move || lab.headers.update(|all| all.retain(|h| h.id != id))),
            ))
            .spacing(8.0)
        },
    );
    col![
        text(translations().headers).bold(),
        rows,
        row![
            button(translations().add_header)
                .icon(icons::PLUS)
                .on_click(move || lab.add_header(String::new(), String::new()))
        ],
    ]
    .gap(8)
    .stretch()
}

/// What became of the last message, in words.
fn result(lab: Lab, busy: impl IntoReactive<bool> + 'static) -> impl View {
    let body = dyn_view(
        move || lab.outcome.get(),
        |outcome| {
            let t = translations();
            match outcome {
                None => text(t.nothing_yet).muted().boxed(),
                Some(Outcome::Published(sent)) => published(sent).boxed(),
                Some(Outcome::Answered(reply)) => answered(reply).boxed(),
                Some(Outcome::Failed(error)) => in_words(error).boxed(),
            }
        },
    );
    card(
        col![
            text(translations().result).heading(),
            busy_indicator(busy, body),
        ]
        .gap(12)
        .stretch(),
    )
}

fn published(sent: &Published) -> impl View + use<> {
    let t = translations();
    let how = match &sent.stored {
        Some((stream, seq)) => t.stored(stream.clone(), *seq).get(),
        None => t.unconfirmed.get(),
    };
    col![
        info_bar(how).title(t.published(sent.size)).success(),
        show(sent.duplicate, info_bar(t.duplicate).warning()),
    ]
    .gap(8)
    .stretch()
}

/// The error a service put into the headers of its answer.
fn service_error(headers: &[(String, String)]) -> Option<String> {
    let header = |wanted: &str| {
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    };
    match (
        header("Nats-Service-Error"),
        header("Nats-Service-Error-Code"),
    ) {
        (Some(text), Some(code)) => Some(format!("{text} ({code})")),
        (Some(text), None) => Some(text.to_owned()),
        (None, Some(code)) => Some(code.to_owned()),
        (None, None) => None,
    }
}

fn answered(reply: &Reply) -> impl View + use<> {
    let t = translations();
    let ms = format!("{:.1}", reply.took_us as f64 / 1000.0);
    let error = service_error(&reply.headers);
    let headers = if reply.headers.is_empty() {
        text(t.no_headers).muted().wrap().boxed()
    } else {
        let mut list = details();
        for (name, value) in &reply.headers {
            list = list.item(detail(name.clone(), value.clone()).monospace());
        }
        list.lines().boxed()
    };
    col![
        text(t.answered(ms)).bold(),
        match error {
            Some(error) => info_bar(t.service_error(error)).danger().boxed(),
            None => row![].boxed(),
        },
        details().item(detail(t.reply_subject, reply.subject.clone()).monospace()),
        text(t.headers).bold(),
        headers,
        text(t.body).bold(),
        payload_view(reply.payload.clone()),
    ]
    .gap(10)
    .stretch()
}

fn in_words(error: &ApiError) -> impl View + use<> {
    let t = translations();
    let (title, line) = match error {
        ApiError::NoResponders => (t.no_responders.get(), t.no_responders_line.get()),
        ApiError::Timeout(_) => (t.timed_out.get(), error.to_string()),
        ApiError::Offline(_) => (t.offline.get(), error.to_string()),
        ApiError::Forbidden(_) | ApiError::SignedOut => (t.forbidden.get(), error.to_string()),
        ApiError::NotFound(_) => (t.not_stored.get(), error.to_string()),
        ApiError::Invalid(_) => (t.invalid.get(), error.to_string()),
        ApiError::Nats(_) => (t.refused.get(), error.to_string()),
        ApiError::Unavailable(_) => (t.unavailable.get(), error.to_string()),
        ApiError::Conflict(_) | ApiError::Internal(_) => (t.failed.get(), error.to_string()),
    };
    info_bar(line).title(title).danger()
}

/// The commands of the `nats` CLI for what is in the editor.
fn command_view(lab: Lab) -> impl View {
    let t = translations();
    let draft = lab.draft();
    let seconds = lab.seconds.get_untracked();
    let shell = signal(Shell::Posix);
    let encoded = load(move || {
        lab.relay.call(EncodeDraft {
            cluster: lab.cluster,
            draft: lab.draft(),
        })
    });
    let subject = draft.subject.clone();
    let headers = draft.headers.clone();
    let built = encoded.view(move |payload: Payload| {
        let (subject, headers) = (subject.clone(), headers.clone());
        if payload.is_cut() {
            return info_bar(translations().cli_cut).warning().boxed();
        }
        dyn_view(
            move || shell.get(),
            move |&shell| {
                let sent = Sent {
                    subject: &subject,
                    headers: &headers,
                    body: &payload.bytes.0,
                };
                let publish = cli::command(shell, &sent, None);
                let request = cli::command(shell, &sent, Some(seconds));
                let t = translations();
                let one = |title: String, copy: String, command: String| {
                    let copied = command.clone();
                    col![
                        text(title.clone()).bold(),
                        code_box(command)
                            .line_numbers(false)
                            .quiet()
                            .rows(1, 8)
                            .accessible_label(title),
                        row![button(copy).icon(icons::COPY).on_click_with(move |cx| {
                            cx.clipboard_set(&copied);
                            lab.relay.toasts.success(translations().copied.get());
                        })],
                    ]
                    .gap(6)
                    .stretch()
                };
                match (publish, request) {
                    (Some(publish), Some(request)) => col![
                        one(t.cli_publish.get(), t.copy_publish.get(), publish),
                        one(t.cli_request.get(), t.copy_request.get(), request),
                    ]
                    .gap(14)
                    .stretch()
                    .boxed(),
                    _ => info_bar(t.cli_binary).warning().boxed(),
                }
            },
        )
        .boxed()
    });
    scroll_viewer(
        col![
            segmented([Shell::Posix, Shell::PowerShell], shell).format_label(|shell| {
                match shell {
                    Shell::Posix => translations().bash.get(),
                    Shell::PowerShell => translations().powershell.get(),
                }
            }),
            built,
            text(t.cli_note).caption().muted().wrap(),
        ]
        .gap(12)
        .stretch(),
    )
}

fn save_form(
    lab: Lab,
    drafts: Load<Vec<SavedDraft>>,
    open: RwSignal<bool>,
    deleting: RwSignal<bool>,
) -> impl View {
    let t = translations();
    let kept = lab.kept.get_untracked().filter(|k| k.mine);
    let name = signal(kept.as_ref().map(|k| k.name.clone()).unwrap_or_default());
    let shared = signal(kept.as_ref().is_some_and(|k| k.shared));
    let save = task(move |id: Option<i64>| {
        let name = name.get_untracked();
        let shared = shared.get_untracked();
        let draft = lab.draft();
        let answer = lab.relay.call(DraftSave {
            cluster: lab.cluster,
            id,
            name: name.clone(),
            request: lab.as_request.get_untracked(),
            draft,
            shared,
        });
        async move {
            answer.await.map(|id| Kept {
                id,
                name,
                shared,
                mine: true,
            })
        }
    })
    .on_success(move |kept| {
        lab.kept.set(Some(kept));
        open.set(false);
        drafts.refresh();
        lab.relay.toasts.success(translations().saved.get());
    });
    let id = kept.as_ref().map(|k| k.id);
    let as_new = match id {
        Some(_) => button(t.save_new).on_click(move || save.run(None)).boxed(),
        None => row![].boxed(),
    };
    let delete = match id {
        Some(_) => button(t.delete)
            .danger()
            .on_click(move || {
                open.set(false);
                deleting.set(true);
            })
            .boxed(),
        None => row![].boxed(),
    };
    form![
        text_input(name).label(t.draft_name).required(),
        checkbox(t.share, shared),
        failure(save),
        wrap_panel((
            delete,
            as_new,
            button(t.cancel).on_click(move || open.set(false)),
            submit_button(t.save),
        ))
        .spacing(8.0),
    ]
    .on_submit(move || save.run(id))
}

fn delete_draft(lab: Lab, drafts: Load<Vec<SavedDraft>>, open: RwSignal<bool>) -> Action<(), ()> {
    let id = lab.kept.get_untracked().map(|k| k.id);
    task(move |()| {
        lab.relay.call(DraftDelete {
            cluster: lab.cluster,
            id: id.unwrap_or_default(),
        })
    })
    .on_success(move |()| {
        lab.kept.set(None);
        open.set(false);
        drafts.refresh();
    })
}

fn saved_drafts(lab: Lab, drafts: Load<Vec<SavedDraft>>) -> impl View {
    let t = translations();
    let rows = signal(Vec::<SavedDraft>::new());
    Effect::new(move || {
        if let Some(all) = drafts.value() {
            rows.set_if_changed(all);
        }
    });
    let columns = vec![
        Column::text(t.draft_name, |d: &SavedDraft| &d.name)
            .id("name")
            .flex(1.0),
        Column::text(t.subject, |d: &SavedDraft| &d.draft.subject)
            .id("subject")
            .trimming(TextTrimming::MiddleEllipsis)
            .flex(1.0),
        Column::computed(t.kind, |d: &SavedDraft| {
            if d.request {
                translations().cli_request.get()
            } else {
                translations().cli_publish.get()
            }
        })
        .id("kind")
        .width(110.0)
        .hide_below(600),
        Column::computed(t.shared, |d: &SavedDraft| {
            if d.shared {
                translations().shared.get()
            } else {
                translations().private.get()
            }
        })
        .id("shared")
        .width(130.0)
        .hide_below(480),
        Column::computed(t.changed, |d: &SavedDraft| date_time(d.changed))
            .id("changed")
            .width(210.0)
            .hide_below(720),
    ];
    let list = table(rows, |d: &SavedDraft| d.id)
        .columns(columns)
        .row_height(40.0)
        .row_lines()
        .max_rows(8)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(12.0)
        .empty(|| empty_state(translations().no_drafts))
        .on_activate(move |id| {
            let found = rows.with_untracked(|all| all.iter().find(|d| d.id == id).cloned());
            if let Some(draft) = found {
                lab.load(&draft);
            }
        })
        .activate_on_click()
        .accessible_label(t.drafts);
    kept(
        drafts,
        panel(
            || text(translations().drafts).heading(),
            || row![],
            inset(list),
        ),
    )
}
