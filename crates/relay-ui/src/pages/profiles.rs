//! Decode profiles: the list in its order, the form of one with a place to try a
//! subject, and import and export as JSON.

use crate::parts::{page, title_row};
use crate::payload::how;
use crate::words::{Failed, tell};
use crate::{Relay, Route};
use relay_api::ClusterId;
use relay_api::decode::*;
use sagui::prelude::*;
use sagui::system::{self, FilePicker};
use sagui_icons as icons;

sagui_i18n::load! {
    en: "locales/profiles/en.toml",
    pt_br: "locales/profiles/pt-BR.toml",
}

#[derive(Clone, Copy)]
struct Screen {
    relay: Relay,
    cluster: ClusterId,
    /// The profile in the form, if one is.
    draft: RwSignal<Option<Profile>>,
    /// The form as it was opened.
    original: RwSignal<Option<Profile>>,
    failed: RwSignal<Option<Failed>>,
    importing: RwSignal<Option<String>>,
    deleting: RwSignal<Option<(i64, String)>>,
    types: RwSignal<Vec<String>>,
}

impl Screen {
    fn open(self, profile: Profile) {
        self.failed.set(None);
        self.original.set(Some(profile.clone()));
        self.draft.set(Some(profile));
    }

    fn close(self) {
        self.draft.set(None);
        self.original.set(None);
    }

    fn dirty(self) -> bool {
        self.draft
            .with_untracked(|d| self.original.with_untracked(|o| d != o))
    }
}

fn blank() -> Profile {
    Profile {
        id: 0,
        name: String::new(),
        enabled: true,
        calls: None,
        mappings: Vec::new(),
    }
}

/// Rules that fit many systems, to start from.
fn usual_calls() -> CallRules {
    CallRules {
        call: "rpc.{service}.{caller}.{method}".into(),
        method_header: "Rpc-Method".into(),
        call_id_header: "Rpc-Call-Id".into(),
        status_header: "Rpc-Status".into(),
        frame_header: "Rpc-Frame".into(),
        sequence_header: "Rpc-Seq".into(),
        count_header: "Rpc-Count".into(),
        inboxes: true,
        ..CallRules::default()
    }
}

/// An exported profile, as a new one.
fn read_profile(json: &str) -> Result<Profile, String> {
    let mut profile: Profile = serde_json::from_str(json).map_err(|e| e.to_string())?;
    profile.id = 0;
    Ok(profile)
}

pub fn screen(relay: Relay, cluster: ClusterId) -> impl View {
    let screen = Screen {
        relay,
        cluster,
        draft: signal(None),
        original: signal(None),
        failed: signal(None),
        importing: signal(None),
        deleting: signal(None),
        types: signal(Vec::new()),
    };
    let types = load(move || relay.call(TypeNames { cluster }));
    Effect::new(move || {
        if let Some(names) = types.value() {
            screen.types.set_if_changed(names);
        }
    });
    let list = load(move || relay.call(ProfileList { cluster }));
    // Changes in the form are not lost by a click elsewhere.
    let asking = signal(None::<Leaving<Route>>);
    relay.router.guard(move |leaving| {
        if !screen.dirty() {
            return true;
        }
        asking.set(Some(leaving));
        false
    });
    // Only whether there is a form, so that typing does not build it again.
    let editing = memo(move || screen.draft.with(Option::is_some));
    let content = dyn_view(
        move || editing.get(),
        move |&editing| {
            if editing {
                editor(screen, list).boxed()
            } else {
                overview(screen, list).boxed()
            }
        },
    );
    stack![
        page(content),
        import_dialog(screen),
        delete_dialog(screen, list),
        leave_dialog(screen, asking),
    ]
}

fn overview(screen: Screen, list: Load<Vec<Profile>>) -> impl View {
    let t = translations().page;
    let title = move || {
        col![
            text(t.title).title(),
            text(t.subtitle).muted().wrap().caption()
        ]
        .gap(2)
    };
    let actions = move || {
        show(
            move || screen.relay.may_configure(screen.cluster),
            wrap_panel((
                button(t.import)
                    .icon(icons::UPLOAD)
                    .on_click(move || screen.importing.set(Some(String::new()))),
                button(t.new)
                    .icon(icons::PLUS)
                    .primary()
                    .on_click(move || screen.open(blank())),
            ))
            .spacing_xy(8.0, 8.0),
        )
    };
    col![
        title_row(520.0, title, actions),
        list.view(move |all: Vec<Profile>| rows(screen, list, all)),
    ]
    .gap(16)
    .stretch()
}

fn rows(screen: Screen, list: Load<Vec<Profile>>, all: Vec<Profile>) -> AnyView {
    let t = translations().page;
    if all.is_empty() {
        return empty_state(t.empty_title).description(t.empty_line).boxed();
    }
    let save = task(move |profile: Profile| {
        let cluster = screen.cluster;
        screen.relay.call(ProfileSave { cluster, profile })
    })
    .on_success(move |_| list.refresh())
    .on_error(move |message| {
        screen.relay.toasts.danger(message);
    });
    let order = task(move |ids: Vec<i64>| {
        let cluster = screen.cluster;
        screen.relay.call(ProfileSetOrder { cluster, ids })
    })
    .on_success(move |()| list.refresh())
    .on_error(move |message| {
        screen.relay.toasts.danger(message);
    });
    let ids: Vec<i64> = all.iter().map(|p| p.id).collect();
    let count = all.len();
    let cards = all.into_iter().enumerate().map(|(i, profile)| {
        let may = move || screen.relay.may_configure(screen.cluster);
        let moved = |to: usize| {
            let mut ids = ids.clone();
            ids.swap(i, to);
            ids
        };
        let (earlier, later) = (
            moved(i.saturating_sub(1)),
            moved((i + 1).min(count.saturating_sub(1))),
        );
        let enabled = {
            let profile = profile.clone();
            Binding::new(
                {
                    let on = profile.enabled;
                    move || on
                },
                move |on: bool| {
                    let mut changed = profile.clone();
                    changed.enabled = on;
                    save.run(changed);
                },
            )
        };
        let mut summary = Vec::new();
        if let Some(calls) = &profile.calls {
            summary.push(t.calls_summary(calls.call.clone()).get());
        }
        summary.push(t.mappings_summary(profile.mappings.len()).get());
        let (edited, exported) = (profile.clone(), profile.clone());
        let (id, name) = (profile.id, profile.name.clone());
        let buttons = wrap_panel((
            show(
                may,
                icon_button(icons::ARROW_UP, t.up)
                    .quiet()
                    .enabled(i > 0)
                    .on_click(move || order.run(earlier.clone())),
            ),
            show(
                may,
                icon_button(icons::ARROW_DOWN, t.down)
                    .quiet()
                    .enabled(i + 1 < count)
                    .on_click(move || order.run(later.clone())),
            ),
            show(
                may,
                button(t.edit)
                    .icon(icons::PENCIL)
                    .on_click(move || screen.open(edited.clone())),
            ),
            button(t.export)
                .icon(icons::DOWNLOAD)
                .quiet()
                .on_click(move || export(screen, &exported)),
            show(
                may,
                icon_button(icons::TRASH_2, t.delete)
                    .quiet()
                    .on_click(move || screen.deleting.set(Some((id, name.clone())))),
            ),
        ))
        .spacing_xy(4.0, 4.0);
        let head = row![
            badge(format!("{}", i + 1)),
            toggle_switch("", enabled)
                .accessible_label(t.enabled(profile.name.clone()))
                .enabled(may),
            text(profile.name).heading().wrap().flex(1.0),
        ]
        .gap(10)
        .align(Alignment::Center);
        let line = text(summary.join(" · ")).muted().monospace().wrap();
        card(col![head, line, buttons].gap(8).stretch())
            .padding(Insets::uniform(14.0))
            .boxed()
    });
    column(cards.collect::<Vec<_>>()).gap(10).stretch().boxed()
}

fn export(screen: Screen, profile: &Profile) {
    let json = serde_json::to_string_pretty(profile).unwrap_or_default();
    let done = move |result: Result<(), system::SystemError>| {
        if let Err(error) = result
            && error != system::SystemError::Cancelled
        {
            screen.relay.toasts.danger(error.to_string());
        }
    };
    let name = format!("{}.json", profile.name);
    if let Err(error) = system::save_file(&name, "application/json", json, done) {
        screen.relay.toasts.danger(error.to_string());
    }
}

/// A field of the draft, both ways.
fn field(
    screen: Screen,
    read: impl Fn(&Profile) -> String + 'static,
    write: impl Fn(&mut Profile, String) + 'static,
) -> Binding<String> {
    Binding::new(
        move || {
            screen
                .draft
                .with(|d| d.as_ref().map(&read))
                .unwrap_or_default()
        },
        move |value: String| {
            screen.draft.update(|d| {
                if let Some(d) = d {
                    write(d, value);
                }
            });
        },
    )
}

/// A field of the call rules.
fn rule(screen: Screen, get: fn(&mut CallRules) -> &mut String) -> Binding<String> {
    field(
        screen,
        move |p| {
            p.calls
                .clone()
                .map(|mut c| get(&mut c).clone())
                .unwrap_or_default()
        },
        move |p, value| {
            if let Some(calls) = &mut p.calls {
                *get(calls) = value;
            }
        },
    )
}

fn editor(screen: Screen, list: Load<Vec<Profile>>) -> impl View {
    let t = translations().page;
    let save = task(move |profile: Profile| {
        let cluster = screen.cluster;
        screen.relay.call(ProfileSave { cluster, profile })
    })
    .on_success(move |_| {
        screen.relay.toasts.success(t.saved.get());
        screen.close();
        list.refresh();
    });
    let save = tell(save, screen.failed);
    let name = field(screen, |p| p.name.clone(), |p, v| p.name = v);
    let has_calls = Binding::new(
        move || {
            screen
                .draft
                .with(|d| d.as_ref().is_some_and(|d| d.calls.is_some()))
        },
        move |on: bool| {
            let before = screen
                .original
                .with_untracked(|o| o.as_ref()?.calls.clone());
            screen.draft.update(|d| {
                if let Some(d) = d {
                    d.calls = on.then(|| before.unwrap_or_else(usual_calls));
                }
            });
        },
    );
    let calls_on = memo(move || {
        screen
            .draft
            .with(|d| d.as_ref().is_some_and(|d| d.calls.is_some()))
    });
    let title = move || text(t.title).title();
    let actions = move || {
        row![
            button(t.cancel).on_click(move || screen.close()),
            button(t.save)
                .icon(icons::CHECK)
                .primary()
                .busy(move || save.busy())
                .on_click(move || {
                    if let Some(draft) = screen.draft.get_untracked() {
                        save.run(draft);
                    }
                }),
        ]
        .gap(8)
    };
    let error = dyn_view(
        move || screen.failed.get().map(|e| e.to_string()),
        |error| match error {
            Some(error) => info_bar(error.clone()).danger().boxed(),
            None => col![].boxed(),
        },
    );
    col![
        title_row(520.0, title, actions),
        error,
        card(
            col![
                text_input(name).label(t.name),
                toggle_switch(t.is_calls, has_calls)
            ]
            .gap(12)
            .stretch()
        )
        .padding(Insets::uniform(16.0)),
        dyn_view(
            move || calls_on.get(),
            move |&on| {
                if on {
                    calls_form(screen).boxed()
                } else {
                    col![].boxed()
                }
            },
        ),
        mappings(screen),
        unknown_types(screen),
        trial(screen),
    ]
    .gap(16)
    .stretch()
}

fn calls_form(screen: Screen) -> impl View {
    let t = translations().page;
    let input =
        |value: Binding<String>, label: sagui_i18n::Text| text_input(value).label(label).boxed();
    let hinted = |value: Binding<String>, label: sagui_i18n::Text, hint: sagui_i18n::Text| {
        text_input(value).label(label).hint(hint).boxed()
    };
    let batch = Binding::new(
        move || {
            screen
                .draft
                .with(|d| d.as_ref()?.calls.as_ref().map(|c| c.batch))
                .unwrap_or_default()
        },
        move |batch: Prefix| {
            screen.draft.update(|d| {
                if let Some(calls) = d.as_mut().and_then(|d| d.calls.as_mut()) {
                    calls.batch = batch;
                }
            });
        },
    );
    let subjects = col![
        hinted(rule(screen, |c| &mut c.call), t.call, t.calls_line),
        input(rule(screen, |c| &mut c.package), t.package),
        hinted(
            rule(screen, |c| &mut c.method_token),
            t.method_token,
            t.method_token_hint
        ),
        input(rule(screen, |c| &mut c.up), t.up_subject),
        hinted(rule(screen, |c| &mut c.down), t.down_subject, t.down_hint),
        inboxes(screen),
        input(rule(screen, |c| &mut c.error_type), t.error_type),
        input(rule(screen, |c| &mut c.control_type), t.control_type),
        input(rule(screen, |c| &mut c.open_type), t.open_type),
    ]
    .gap(12)
    .stretch();
    let prefixes = [Prefix::Varint, Prefix::U32Le, Prefix::U32Be];
    let headers = col![
        hinted(
            rule(screen, |c| &mut c.method_header),
            t.method_header,
            t.method_header_hint
        ),
        input(rule(screen, |c| &mut c.call_id_header), t.call_id_header),
        input(rule(screen, |c| &mut c.status_header), t.status_header),
        input(rule(screen, |c| &mut c.frame_header), t.frame_header),
        input(rule(screen, |c| &mut c.sequence_header), t.sequence_header),
        input(rule(screen, |c| &mut c.count_header), t.count_header),
        text(t.batch).caption().muted(),
        segmented(prefixes, batch)
            .format_label(|p| match p {
                Prefix::Varint => "Varint".to_owned(),
                Prefix::U32Le => "UInt32 LE".to_owned(),
                Prefix::U32Be => "UInt32 BE".to_owned(),
            })
            .accessible_label(t.batch),
    ]
    .gap(12)
    .stretch();
    col![
        text(t.calls).heading(),
        uniform_grid((
            card(subjects).padding(Insets::uniform(16.0)),
            card(headers).padding(Insets::uniform(16.0)),
        ))
        .min_column_width(300.0)
        .gap(16),
    ]
    .gap(8)
    .stretch()
}

/// Whether every reply inbox is watched, while no pattern says which.
fn inboxes(screen: Screen) -> impl View {
    let t = translations().page;
    let read = move |f: fn(&CallRules) -> bool| {
        screen
            .draft
            .with(|d| d.as_ref()?.calls.as_ref().map(f))
            .unwrap_or_default()
    };
    let on = Binding::new(
        move || read(|c| c.inboxes),
        move |on: bool| {
            screen.draft.update(|d| {
                if let Some(calls) = d.as_mut().and_then(|d| d.calls.as_mut()) {
                    calls.inboxes = on;
                }
            });
        },
    );
    show(
        move || read(|c| c.down.is_empty()),
        col![
            toggle_switch(t.inboxes, on),
            text(t.inboxes_line).caption().muted().wrap(),
        ]
        .gap(4)
        .stretch(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Guess,
    Json,
    Text,
    Binary,
    Protobuf,
}

fn kind_of(format: &Format) -> Kind {
    match format {
        Format::Guess => Kind::Guess,
        Format::Json => Kind::Json,
        Format::Text => Kind::Text,
        Format::Binary => Kind::Binary,
        Format::Protobuf { .. } => Kind::Protobuf,
    }
}

fn format_of(kind: Kind) -> Format {
    match kind {
        Kind::Guess => Format::Guess,
        Kind::Json => Format::Json,
        Kind::Text => Format::Text,
        Kind::Binary => Format::Binary,
        Kind::Protobuf => Format::Protobuf {
            type_name: String::new(),
            reply_type: None,
        },
    }
}

fn mappings(screen: Screen) -> impl View {
    let t = translations().page;
    // The rows are built again only when their number or formats change.
    let shape = memo(move || {
        screen.draft.with(|d| {
            d.as_ref()
                .map(|d| d.mappings.iter().map(|m| kind_of(&m.format)).collect())
                .unwrap_or_else(Vec::<Kind>::new)
        })
    });
    let rows = dyn_view(
        move || shape.get(),
        move |shape| {
            let rows = shape
                .iter()
                .enumerate()
                .map(|(i, &kind)| mapping_row(screen, i, kind).boxed());
            column(rows.collect::<Vec<_>>()).gap(10).stretch()
        },
    );
    let add = button(t.add_mapping).icon(icons::PLUS).on_click(move || {
        screen.draft.update(|d| {
            if let Some(d) = d {
                d.mappings.push(Mapping {
                    pattern: String::new(),
                    format: format_of(Kind::Protobuf),
                });
            }
        });
    });
    card(
        col![
            text(t.mappings).heading(),
            text(t.mappings_line).caption().muted().wrap(),
            rows,
            row![add],
        ]
        .gap(10)
        .stretch(),
    )
    .padding(Insets::uniform(16.0))
}

fn mapping_row(screen: Screen, i: usize, kind: Kind) -> impl View {
    let t = translations().page;
    let pattern = field(
        screen,
        move |p| {
            p.mappings
                .get(i)
                .map(|m| m.pattern.clone())
                .unwrap_or_default()
        },
        move |p, v| {
            if let Some(m) = p.mappings.get_mut(i) {
                m.pattern = v;
            }
        },
    );
    let chosen = Binding::new(
        move || Some(kind),
        move |new: Option<Kind>| {
            screen.draft.update(|d| {
                if let (Some(new), Some(m)) = (new, d.as_mut().and_then(|d| d.mappings.get_mut(i)))
                {
                    m.format = format_of(new);
                }
            });
        },
    );
    let kinds = [
        Kind::Guess,
        Kind::Json,
        Kind::Text,
        Kind::Binary,
        Kind::Protobuf,
    ];
    let format = select(kinds, |k| *k)
        .format_label(move |k| {
            match k {
                Kind::Guess => t.guess,
                Kind::Json => t.json,
                Kind::Text => t.text,
                Kind::Binary => t.binary,
                Kind::Protobuf => t.protobuf,
            }
            .get()
        })
        .field_label(t.format)
        .selected(chosen);
    let remove = icon_button(icons::TRASH_2, t.remove_mapping)
        .quiet()
        .on_click(move || {
            screen.draft.update(|d| {
                if let Some(d) = d
                    && i < d.mappings.len()
                {
                    d.mappings.remove(i);
                }
            });
        });
    let mut fields: Vec<AnyView> =
        vec![text_input(pattern).label(t.pattern).boxed(), format.boxed()];
    if kind == Kind::Protobuf {
        let type_name = field(
            screen,
            move |p| match p.mappings.get(i).map(|m| &m.format) {
                Some(Format::Protobuf { type_name, .. }) => type_name.clone(),
                _ => String::new(),
            },
            move |p, v| {
                if let Some(Format::Protobuf { type_name, .. }) =
                    p.mappings.get_mut(i).map(|m| &mut m.format)
                {
                    *type_name = v;
                }
            },
        );
        let reply = field(
            screen,
            move |p| match p.mappings.get(i).map(|m| &m.format) {
                Some(Format::Protobuf { reply_type, .. }) => reply_type.clone().unwrap_or_default(),
                _ => String::new(),
            },
            move |p, v| {
                if let Some(Format::Protobuf { reply_type, .. }) =
                    p.mappings.get_mut(i).map(|m| &mut m.format)
                {
                    *reply_type = (!v.is_empty()).then_some(v);
                }
            },
        );
        fields.push(text_input(type_name).label(t.r#type).boxed());
        fields.push(text_input(reply).label(t.reply_type).boxed());
    }
    row![
        uniform_grid(fields)
            .min_column_width(200.0)
            .gap(8)
            .flex(1.0),
        remove,
    ]
    .gap(8)
    .align(Alignment::Center)
}

/// The type names of the form that no schema declares.
fn missing(profile: &Profile, types: &[String]) -> Vec<String> {
    let mut named: Vec<&str> = Vec::new();
    for mapping in &profile.mappings {
        if let Format::Protobuf {
            type_name,
            reply_type,
        } = &mapping.format
        {
            named.push(type_name);
            named.extend(reply_type.as_deref());
        }
    }
    if let Some(calls) = &profile.calls {
        named
            .extend([&calls.error_type, &calls.control_type, &calls.open_type].map(String::as_str));
    }
    let mut missing: Vec<String> = named
        .into_iter()
        .filter(|name| !name.is_empty() && !name.starts_with("google.protobuf."))
        .filter(|name| !types.iter().any(|t| t == name))
        .map(str::to_owned)
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

fn unknown_types(screen: Screen) -> impl View {
    let names = memo(move || {
        screen.types.with(|types| {
            screen.draft.with(|d| {
                d.as_ref()
                    .map(|d| missing(d, types).join(", "))
                    .unwrap_or_default()
            })
        })
    });
    dyn_view(
        move || names.get(),
        |names| {
            if names.is_empty() {
                return col![].boxed();
            }
            info_bar(translations().page.unknown_types(names.clone()))
                .warning()
                .boxed()
        },
    )
}

fn header_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// What the profile as it is in the form makes of a subject, step by step.
fn trial(screen: Screen) -> impl View {
    let t = translations().page;
    let subject = signal(String::new());
    let headers = signal(String::new());
    let found = load(move || {
        let (subject, headers) = (subject.get(), header_lines(&headers.get()));
        let mut draft = screen.draft.get();
        if let Some(draft) = &mut draft
            && draft.name.is_empty()
        {
            // Not yet named; the backend asks for one only to save.
            draft.name = "…".into();
        }
        let question = SubjectResolve {
            cluster: screen.cluster,
            subject: subject.clone(),
            headers,
            draft,
        };
        let answer = (!subject.is_empty()).then(|| screen.relay.call(question));
        async move {
            match answer {
                Some(answer) => answer.await.map(Some),
                None => Ok(None),
            }
        }
    });
    let result = found.view(move |found: Option<Resolved>| match found {
        Some(found) if found.steps.is_empty() => info_bar(t.nothing).warning().boxed(),
        Some(found) => how(&found.steps),
        None => col![].boxed(),
    });
    card(
        col![
            text(t.try_title).heading(),
            text(t.try_line).caption().muted().wrap(),
            text_input(subject).label(t.subject).icon(icons::SCAN_LINE),
            multi_line_text_box(headers).label(t.headers).rows(2, 5),
            result,
        ]
        .gap(10)
        .stretch(),
    )
    .padding(Insets::uniform(16.0))
}

fn import_dialog(screen: Screen) -> impl View {
    let t = translations().page;
    let open = Binding::new(
        move || screen.importing.with(Option::is_some),
        move |_| screen.importing.set(None),
    );
    dialog(open, move || {
        let json = signal(screen.importing.get_untracked().unwrap_or_default());
        let failed = signal(None::<String>);
        let choose = move || {
            let picker = FilePicker::new().kinds([".json"]);
            let done = move |files: Vec<system::PickedFile>| {
                let text = files.first().and_then(|f| f.read().ok());
                if let Some(text) = text.and_then(|b| String::from_utf8(b).ok()) {
                    json.set(text);
                }
            };
            if let Err(error) = system::pick_files(picker, done) {
                failed.set(Some(error.to_string()));
            }
        };
        let accept = move || match read_profile(&json.get_untracked()) {
            Ok(profile) => {
                screen.importing.set(None);
                screen.open(profile);
                // It is not saved yet, so leaving it asks first.
                screen.original.set(None);
            }
            Err(error) => failed.set(Some(t.bad_json(error).get())),
        };
        let error = dyn_view(
            move || failed.get(),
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
                button(t.cancel).on_click(move || screen.importing.set(None)),
                button(t.import).primary().on_click(accept),
            )),
        ]
        .gap(12)
        .stretch()
    })
    .title(t.import_title)
    .width(640.0)
}

fn delete_dialog(screen: Screen, list: Load<Vec<Profile>>) -> impl View {
    let t = translations().page;
    let delete = task(move |id: i64| {
        let cluster = screen.cluster;
        screen.relay.call(ProfileDelete { cluster, id })
    })
    .on_success(move |()| list.refresh())
    .on_error(move |message| {
        screen.relay.toasts.danger(message);
    });
    let open = Binding::new(
        move || screen.deleting.with(Option::is_some),
        move |_| screen.deleting.set(None),
    );
    dialog(open, move || {
        let (id, name) = screen.deleting.get_untracked().unwrap_or_default();
        col![
            text(t.delete_line(name)).wrap(),
            dialog_buttons((
                button(t.cancel).on_click(move || screen.deleting.set(None)),
                button(t.delete).danger().on_click(move || {
                    delete.run(id);
                    screen.deleting.set(None);
                }),
            )),
        ]
        .gap(16)
        .stretch()
    })
    .title(t.delete_title)
}

fn leave_dialog(screen: Screen, asking: RwSignal<Option<Leaving<Route>>>) -> impl View {
    let t = translations().page;
    let open = Binding::new(
        move || asking.with(Option::is_some),
        move |_| asking.set(None),
    );
    dialog(open, move || {
        col![
            text(t.leave_line).wrap(),
            dialog_buttons((
                button(t.stay).on_click(move || asking.set(None)),
                button(t.leave).danger().on_click(move || {
                    let leaving = asking.get_untracked();
                    asking.set(None);
                    screen.close();
                    if let Some(leaving) = leaving {
                        leaving.proceed();
                    }
                }),
            )),
        ]
        .gap(16)
        .stretch()
    })
    .title(t.leave_title)
}
