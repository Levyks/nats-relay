//! The settings of a cluster: how to reach it, what a test says, who may use it,
//! and forgetting it.

use super::{level_name, translations};
use crate::words::Failed;
use crate::{Relay, Route, parts};
use relay_api::access::{GrantList, GrantSet, User, UserId, UserNames};
use relay_api::clusters::*;
use relay_api::{ClusterId, Level};
use sagui::prelude::*;
use sagui::system;
use sagui_icons as icons;

/// A `.creds` file is some hundred bytes.
const CREDS: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    None,
    Password,
    Token,
    Creds,
    NKey,
}

fn kind_of(auth: &Auth) -> Kind {
    match auth {
        Auth::None => Kind::None,
        Auth::Password { .. } => Kind::Password,
        Auth::Token { .. } => Kind::Token,
        Auth::Credentials { .. } => Kind::Creds,
        Auth::NKey { .. } => Kind::NKey,
    }
}

/// One way of signing in, as it is being entered.
#[derive(Clone, Copy)]
struct AuthFields {
    kind: RwSignal<Kind>,
    user: RwSignal<String>,
    secret: RwSignal<String>,
    /// The name of the chosen file, whose contents are not shown.
    file: RwSignal<Option<String>>,
    /// The kind whose secret is stored.
    stored: RwSignal<Option<Kind>>,
}

impl AuthFields {
    fn new(auth: &Auth, saved: bool) -> Self {
        let user = match auth {
            Auth::Password { user, .. } => user.clone(),
            _ => String::new(),
        };
        let kind = kind_of(auth);
        Self {
            kind: signal(kind),
            user: signal(user),
            secret: signal(String::new()),
            file: signal(None),
            stored: signal(saved.then_some(kind).filter(|k| *k != Kind::None)),
        }
    }

    fn keeps(self) -> bool {
        self.stored.get() == Some(self.kind.get())
    }

    /// Untracked. An empty field keeps the stored secret of the same kind.
    fn auth(self) -> Auth {
        let kind = self.kind.get_untracked();
        let text = self.secret.get_untracked();
        let secret = if text.is_empty() && self.stored.get_untracked() == Some(kind) {
            Secret::Kept
        } else {
            Secret::New(text)
        };
        match kind {
            Kind::None => Auth::None,
            Kind::Password => Auth::Password {
                user: self.user.get_untracked(),
                password: secret,
            },
            Kind::Token => Auth::Token { token: secret },
            Kind::Creds => Auth::Credentials { file: secret },
            Kind::NKey => Auth::NKey { seed: secret },
        }
    }

    /// What was typed is stored now.
    fn saved(self) {
        let kind = self.kind.get_untracked();
        self.stored.set((kind != Kind::None).then_some(kind));
        self.secret.set(String::new());
        self.file.set(None);
    }
}

#[derive(Clone, Copy)]
struct Fields {
    name: RwSignal<String>,
    urls: RwSignal<String>,
    auth: AuthFields,
    system: AuthFields,
    monitoring: RwSignal<String>,
    ca: RwSignal<String>,
    domain: RwSignal<String>,
    production: RwSignal<bool>,
    read_only: RwSignal<bool>,
}

fn lines(text: &str) -> Vec<String> {
    text.split(['\n', ','])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Fields {
    fn new(config: &ClusterConfig, saved: bool) -> Self {
        Self {
            name: signal(config.name.clone()),
            urls: signal(config.urls.join("\n")),
            auth: AuthFields::new(&config.auth, saved),
            system: AuthFields::new(&config.system, saved),
            monitoring: signal(config.monitoring.join("\n")),
            ca: signal(config.tls_ca.clone().unwrap_or_default()),
            domain: signal(config.js_domain.clone().unwrap_or_default()),
            production: signal(config.production),
            read_only: signal(config.read_only),
        }
    }

    fn config(self) -> ClusterConfig {
        let optional = |text: RwSignal<String>| {
            Some(text.get_untracked()).filter(|text| !text.trim().is_empty())
        };
        ClusterConfig {
            name: self.name.get_untracked(),
            urls: lines(&self.urls.get_untracked()),
            auth: self.auth.auth(),
            system: self.system.auth(),
            monitoring: lines(&self.monitoring.get_untracked()),
            tls_ca: optional(self.ca),
            js_domain: optional(self.domain),
            production: self.production.get_untracked(),
            read_only: self.read_only.get_untracked(),
        }
    }
}

pub(crate) fn settings(relay: Relay, id: Option<ClusterId>) -> impl View {
    let t = translations().form;
    let Some(id) = id else {
        return either(
            move || super::can_add(relay),
            editor(relay, None, ClusterConfig::default()),
            parts::page(empty_state(t.new_title).description(t.not_allowed)),
        )
        .boxed();
    };
    load(move || relay.call(ClusterConfigGet { cluster: id }))
        .view(move |config: ClusterConfig| editor(relay, Some(id), config))
        .boxed()
}

fn section(title: sagui_i18n::Text, content: impl View + 'static) -> impl View {
    card(
        col![text(title).heading().wrap(), content]
            .gap(14)
            .stretch(),
    )
}

fn editor(relay: Relay, id: Option<ClusterId>, config: ClusterConfig) -> impl View {
    let t = translations().form;
    let fields = Fields::new(&config, id.is_some());
    let result = signal(None::<Result<TestResult, Failed>>);
    let test = task(move |config: ClusterConfig| relay.call(ClusterTest { config, like: id }))
        .on_success(move |found| result.set(Some(Ok(found))));
    test.on_error(move |text| {
        let error = test.error_as::<Failed>();
        let error = error.map_or_else(|| Failed::because(text), |e| (*e).clone());
        result.set(Some(Err(error)));
    });
    let add = task(move |config: ClusterConfig| relay.call(ClusterAdd { config })).on_success(
        move |_| {
            relay.clusters_changed.update(|n| *n += 1);
            relay.toasts.success(translations().form.added.get());
            relay.router.go(Route::Clusters);
        },
    );
    let change = task(move |config: ClusterConfig| {
        relay.call(ClusterChange {
            cluster: id.unwrap_or(ClusterId(0)),
            config,
        })
    })
    .on_success(move |()| {
        fields.auth.saved();
        fields.system.saved();
        relay.clusters_changed.update(|n| *n += 1);
        relay.toasts.success(translations().form.saved.get());
    });
    let failed = move || add.error().or_else(|| change.error());
    let state = FormState::new();
    let save = if id.is_some() { t.save } else { t.add };
    let form = form![
        section(
            t.connection,
            col![
                text_input(fields.name).label(t.name).validate(|v| {
                    (!v.trim().is_empty())
                        .then_some(())
                        .ok_or(translations().form.missing_name.get())
                }),
                multi_line_text_box(fields.urls)
                    .label(t.urls)
                    .hint(t.urls_hint)
                    .rows(2, 6)
                    .validate(|v| {
                        (!lines(v).is_empty())
                            .then_some(())
                            .ok_or(translations().form.missing_urls.get())
                    }),
            ]
            .gap(12)
            .stretch(),
        ),
        section(t.auth, auth(relay, fields.auth)),
        section(
            t.system,
            col![
                text(t.system_text).muted().wrap(),
                auth(relay, fields.system)
            ]
            .gap(12)
            .stretch(),
        ),
        section(
            t.more,
            col![
                multi_line_text_box(fields.monitoring)
                    .label(t.monitoring)
                    .hint(t.monitoring_hint)
                    .rows(2, 6),
                multi_line_text_box(fields.ca)
                    .label(t.ca)
                    .hint(t.ca_hint)
                    .rows(2, 6),
                text_input(fields.domain)
                    .label(t.domain)
                    .hint(t.domain_hint),
                switch_row(t.production, t.production_hint, fields.production),
                switch_row(t.read_only, t.read_only_hint, fields.read_only),
            ]
            .gap(12)
            .stretch(),
        ),
        show(
            move || failed().is_some(),
            info_bar(move || failed().unwrap_or_default()).danger(),
        ),
        dyn_view(
            move || result.get().map(|r| r.map_err(|e| e.to_string())),
            |result| test_result(result.as_ref())
        ),
        wrap_panel((
            submit_button(save).busy(move || add.busy() || change.busy()),
            button(t.test)
                .icon(icons::ACTIVITY)
                .busy(move || test.busy())
                .on_click(move || {
                    result.set(None);
                    test.run(fields.config());
                }),
        ))
        .gap(8),
    ]
    .gap(16)
    .state(state)
    .on_submit(move || {
        if id.is_some() {
            change.run(fields.config());
        } else {
            add.run(fields.config());
        }
    });
    let title = move || {
        let t = translations().form;
        match id {
            Some(_) => t.title(fields.name.get_untracked()).get(),
            None => t.new_title.get(),
        }
    };
    let mut all = vec![text(title).title().wrap().boxed(), form.boxed()];
    if let Some(id) = id {
        if relay.transport_signs_in() {
            all.push(access(relay, id).boxed());
        }
        all.push(forget(relay, id, fields.name).boxed());
    }
    parts::page(vstack(all).gap(16).stretch().centered(720.0))
}

/// A box to tick, with what it means under it, where it can wrap.
fn switch_row(name: sagui_i18n::Text, hint: sagui_i18n::Text, value: RwSignal<bool>) -> impl View {
    col![checkbox(name, value), text(hint).caption().muted().wrap()]
        .gap(2)
        .stretch()
}

fn auth(relay: Relay, fields: AuthFields) -> impl View {
    let t = translations().form;
    let kinds = [
        Kind::None,
        Kind::Password,
        Kind::Token,
        Kind::Creds,
        Kind::NKey,
    ];
    let kind = select(kinds, |k| *k)
        .format_label(|kind| {
            let t = translations().form;
            match kind {
                Kind::None => t.kind_none,
                Kind::Password => t.kind_password,
                Kind::Token => t.kind_token,
                Kind::Creds => t.kind_creds,
                Kind::NKey => t.kind_nkey,
            }
            .get()
        })
        .selected(Binding::new(
            move || Some(fields.kind.get()),
            move |kind: Option<Kind>| {
                if let Some(kind) = kind
                    && kind != fields.kind.get_untracked()
                {
                    fields.secret.set(String::new());
                    fields.file.set(None);
                    fields.kind.set(kind);
                }
            },
        ))
        .accessible_label(t.auth);
    let inside = dyn_view(
        move || fields.kind.get(),
        move |kind| {
            let t = translations().form;
            let hint = move || {
                if fields.keeps() {
                    translations().form.kept.get()
                } else {
                    String::new()
                }
            };
            let secret =
                |label: sagui_i18n::Text| password_input(fields.secret).label(label).hint(hint);
            match kind {
                Kind::None => row![].boxed(),
                Kind::Password => col![text_input(fields.user).label(t.user), secret(t.password)]
                    .gap(12)
                    .stretch()
                    .boxed(),
                Kind::Token => secret(t.token).boxed(),
                Kind::NKey => secret(t.seed).boxed(),
                Kind::Creds => credentials(relay, fields).boxed(),
            }
        },
    );
    col![
        kind,
        inside,
        show(
            move || fields.keeps(),
            text(t.kept_note).caption().muted().wrap()
        ),
    ]
    .gap(12)
    .stretch()
}

fn choose(relay: Relay, fields: AuthFields) {
    let picker = system::FilePicker::new().kinds([".creds"]);
    let asked = system::pick_files(picker, move |files| {
        let Some(file) = files.first() else {
            return;
        };
        if file.size().is_some_and(|size| size > CREDS) {
            relay.toasts.danger(translations().form.too_large.get());
            return;
        }
        match file.read() {
            Ok(bytes) if bytes.len() as u64 <= CREDS => {
                fields
                    .secret
                    .set(String::from_utf8_lossy(&bytes).into_owned());
                fields.file.set(Some(file.name().to_owned()));
            }
            Ok(_) => {
                relay.toasts.danger(translations().form.too_large.get());
            }
            Err(error) => {
                let said = translations().form.unreadable(error.to_string());
                relay.toasts.danger(said.get());
            }
        }
    });
    if let Err(error) = asked {
        let said = translations().form.unreadable(error.to_string());
        relay.toasts.danger(said.get());
    }
}

/// A chosen file, or else a field to paste into.
fn credentials(relay: Relay, fields: AuthFields) -> impl View {
    let t = translations().form;
    let chosen = move || {
        let file = fields.file.get().unwrap_or_default();
        translations().form.chosen(file).get()
    };
    col![
        either(
            move || fields.file.with(Option::is_some),
            row![
                text(chosen).wrap().flex(1),
                button(t.discard).on_click(move || {
                    fields.secret.set(String::new());
                    fields.file.set(None);
                }),
            ]
            .gap(8)
            .align(Alignment::Center),
            multi_line_text_box(fields.secret)
                .label(t.creds)
                .hint(move || {
                    if fields.keeps() {
                        translations().form.kept.get()
                    } else {
                        String::new()
                    }
                })
                .rows(3, 8),
        ),
        row![
            button(t.choose)
                .icon(icons::FILE_CODE)
                .on_click(move || choose(relay, fields))
        ],
    ]
    .gap(8)
    .stretch()
}

fn test_result(result: Option<&Result<TestResult, String>>) -> AnyView {
    let t = translations().form;
    match result {
        None => row![].boxed(),
        Some(Err(error)) => info_bar(error.clone())
            .title(t.test_failed)
            .danger()
            .boxed(),
        Some(Ok(found)) => {
            let able = |name: sagui_i18n::Text, yes: bool| {
                row![
                    text(name).flex(1),
                    if yes {
                        badge(t.yes).success()
                    } else {
                        badge(t.no).warning()
                    },
                ]
                .gap(8)
                .boxed()
            };
            let ms = format!("{:.1}", found.rtt_us as f64 / 1000.0);
            let abilities = &found.abilities;
            let mut all = vec![
                text(t.test_ok(found.server.clone(), found.version.clone()))
                    .bold()
                    .wrap()
                    .boxed(),
                text(t.rtt(ms)).muted().boxed(),
                able(t.jetstream, abilities.jetstream),
                able(t.system_metrics, abilities.system),
                able(t.monitoring_answers, abilities.monitoring),
            ];
            all.extend(
                abilities
                    .notes
                    .iter()
                    .map(|note| text(note.clone()).caption().muted().wrap().boxed()),
            );
            card(vstack(all).gap(8).stretch()).boxed()
        }
    }
}

const LEVELS: [Level; 3] = [Level::View, Level::Publish, Level::Manage];

fn levels(
    value: impl Bind<Option<Level>> + 'static,
    name: impl sagui::widgets::label::IntoTextSource,
) -> impl View {
    select(LEVELS, |l| *l)
        .format_label(|level| level_name(*level).get())
        .selected(value)
        .accessible_label(name)
        .width(160.0)
}

/// Who may use the cluster. Only where people sign in.
fn access(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations().access;
    let granted = load(move || relay.call(GrantList { cluster }));
    let names = load(move || relay.call(UserNames { cluster }));
    let set = task(move |(user, level): (UserId, Option<Level>)| {
        relay.call(GrantSet {
            cluster,
            user,
            level,
        })
    })
    .on_success(move |()| granted.refresh())
    .on_error(move |error| {
        relay.toasts.danger(error);
        // Shows what still holds.
        granted.refresh();
    });
    let user = signal(None::<UserId>);
    let level = signal(Some(Level::View));
    let others = signal(Vec::<(UserId, String)>::new());
    Effect::new(move || {
        let have: Vec<UserId> = granted
            .value()
            .unwrap_or_default()
            .iter()
            .map(|(user, _)| user.id)
            .collect();
        let mut names = names.value().unwrap_or_default();
        names.retain(|(id, _)| !have.contains(id));
        others.set_if_changed(names);
    });
    let rows = granted.view(move |granted: Vec<(User, Level)>| {
        if granted.is_empty() {
            return text(translations().access.nobody).muted().wrap().boxed();
        }
        let rows: Vec<AnyView> = granted
            .into_iter()
            .map(|(user, level)| {
                let t = translations().access;
                let id = user.id;
                let value = Binding::new(
                    move || Some(level),
                    move |new: Option<Level>| {
                        if new.is_some() && new != Some(level) {
                            set.run((id, new));
                        }
                    },
                );
                row![
                    text(user.name.clone()).wrap().flex(1),
                    levels(value, t.level_of(user.name.clone())),
                    icon_button(icons::X, t.remove(user.name.clone()))
                        .quiet()
                        .on_click(move || set.run((id, None))),
                ]
                .gap(8)
                .align(Alignment::Center)
                .boxed()
            })
            .collect();
        vstack(rows).gap(8).stretch().boxed()
    });
    let add = wrap_panel((
        select(others, |(id, _)| *id)
            .label(|(_, name)| name)
            .selected(user)
            .placeholder(t.choose)
            .accessible_label(t.user)
            .width(220.0),
        levels(level, t.level),
        button(t.give)
            .enabled(move || user.get().is_some())
            .on_click(move || {
                if let (Some(id), Some(level)) = (user.get_untracked(), level.get_untracked()) {
                    set.run((id, Some(level)));
                    user.set(None);
                }
            }),
    ))
    .gap(8);
    section(
        t.title,
        col![text(t.text).muted().wrap(), rows, add]
            .gap(12)
            .stretch(),
    )
}

fn forget(relay: Relay, cluster: ClusterId, name: RwSignal<String>) -> impl View {
    let t = translations().forget;
    let open = signal(false);
    let forget = task(move |()| relay.call(ClusterForget { cluster }))
        .on_success(move |()| {
            open.set(false);
            relay.clusters_changed.update(|n| *n += 1);
            relay.toasts.success(translations().forget.done.get());
            relay.router.go(Route::Clusters);
        })
        .on_error(move |error| {
            relay.toasts.danger(error);
        });
    let asking = dialog(open, move || {
        col![
            text(t.text).wrap(),
            dialog_buttons((
                button(t.cancel).on_click(move || open.set(false)),
                button(t.confirm)
                    .danger()
                    .busy(move || forget.busy())
                    .on_click(move || forget.run(())),
            )),
        ]
        .gap(16)
        .stretch()
    })
    .title(move || translations().forget.dialog(name.get_untracked()).get());
    let ask = row![button(t.button).danger().on_click(move || open.set(true))];
    section(
        t.title,
        col![text(t.text).muted().wrap(), ask, asking]
            .gap(12)
            .stretch(),
    )
}
