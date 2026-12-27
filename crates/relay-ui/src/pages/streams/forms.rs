//! Creating and changing a stream, with what changes shown before it is saved.

use super::common::{count, failure};
use super::translations;
use crate::Relay;
use relay_api::ClusterId;
use relay_api::jetstream::*;
use sagui::prelude::*;

/// Where a change can remove messages that are there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Warning {
    Age,
    Bytes,
    Messages,
    PerSubject,
    Retention,
}

fn lower<T: PartialOrd>(old: Option<T>, new: Option<T>) -> bool {
    match (old, new) {
        (None, Some(_)) => true,
        (Some(old), Some(new)) => new < old,
        (_, None) => false,
    }
}

pub(crate) fn warnings(old: &StreamConfig, new: &StreamConfig) -> Vec<Warning> {
    [
        (lower(old.max_age_ms, new.max_age_ms), Warning::Age),
        (lower(old.max_bytes, new.max_bytes), Warning::Bytes),
        (lower(old.max_messages, new.max_messages), Warning::Messages),
        (
            lower(old.max_messages_per_subject, new.max_messages_per_subject),
            Warning::PerSubject,
        ),
        (old.retention != new.retention, Warning::Retention),
    ]
    .into_iter()
    .filter_map(|(yes, warning)| yes.then_some(warning))
    .collect()
}

fn warning_text(warning: Warning) -> String {
    let t = translations().warn;
    match warning {
        Warning::Age => t.age.get(),
        Warning::Bytes => t.bytes.get(),
        Warning::Messages => t.messages.get(),
        Warning::PerSubject => t.per_subject.get(),
        Warning::Retention => t.retention.get(),
    }
}

pub(crate) fn retention_name(retention: Retention) -> String {
    let t = translations().retention;
    match retention {
        Retention::Limits => t.limits.get(),
        Retention::Interest => t.interest.get(),
        Retention::WorkQueue => t.work_queue.get(),
    }
}

pub(crate) fn storage_name(storage: Storage) -> String {
    let t = translations().storage;
    match storage {
        Storage::File => t.file.get(),
        Storage::Memory => t.memory.get(),
    }
}

pub(crate) fn discard_name(discard: Discard) -> String {
    let t = translations().discard;
    match discard {
        Discard::Old => t.old.get(),
        Discard::New => t.new.get(),
    }
}

/// A setting that differs: its name, what it is and what it would be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub name: String,
    pub old: String,
    pub new: String,
}

/// The settings of a configuration, as words.
fn settings(relay: Relay, c: &StreamConfig) -> Vec<(String, String)> {
    let t = translations();
    let f = t.form;
    let limit = |value: Option<u64>| match value {
        Some(value) => count(relay, value),
        None => t.common.no_limit.get(),
    };
    let yes = |value: bool| match value {
        true => t.common.yes.get(),
        false => t.common.no.get(),
    };
    vec![
        (f.description.get(), c.description.clone()),
        (f.subjects.get(), c.subjects.join(", ")),
        (f.retention.get(), retention_name(c.retention)),
        (f.storage.get(), storage_name(c.storage)),
        (f.discard.get(), discard_name(c.discard)),
        (f.replicas.get(), c.replicas.to_string()),
        (f.max_age.get(), limit(c.max_age_ms.map(|ms| ms / 1000))),
        (f.max_bytes.get(), limit(c.max_bytes)),
        (f.max_messages.get(), limit(c.max_messages)),
        (f.max_per_subject.get(), limit(c.max_messages_per_subject)),
        (f.max_size.get(), limit(c.max_message_size.map(u64::from))),
        (
            f.duplicate.get(),
            (c.duplicate_window_ms / 1000).to_string(),
        ),
        (f.allow_direct.get(), yes(c.allow_direct)),
        (f.allow_rollup.get(), yes(c.allow_rollup)),
        (f.deny_delete.get(), yes(c.deny_delete)),
        (f.deny_purge.get(), yes(c.deny_purge)),
    ]
}

/// Every setting of the form, with its value.
pub(crate) fn summary(relay: Relay, config: &StreamConfig) -> impl View + use<> {
    let settings = settings(relay, config).into_iter();
    details()
        .items(settings.map(|(name, value)| sagui::prelude::detail(name, value)))
        .lines()
}

pub(crate) fn changes(relay: Relay, old: &StreamConfig, new: &StreamConfig) -> Vec<Change> {
    settings(relay, old)
        .into_iter()
        .zip(settings(relay, new))
        .filter(|((_, old), (_, new))| old != new)
        .map(|((name, old), (_, new))| Change { name, old, new })
        .collect()
}

/// The values under edit.
#[derive(Clone, Copy)]
struct Fields {
    name: RwSignal<String>,
    description: RwSignal<String>,
    subjects: RwSignal<String>,
    retention: RwSignal<Retention>,
    storage: RwSignal<Storage>,
    discard: RwSignal<Discard>,
    replicas: RwSignal<u32>,
    max_age_s: RwSignal<Option<u64>>,
    max_bytes: RwSignal<Option<u64>>,
    max_messages: RwSignal<Option<u64>>,
    max_per_subject: RwSignal<Option<u64>>,
    max_size: RwSignal<Option<u32>>,
    duplicate_s: RwSignal<u64>,
    allow_direct: RwSignal<bool>,
    allow_rollup: RwSignal<bool>,
    deny_delete: RwSignal<bool>,
    deny_purge: RwSignal<bool>,
}

/// Seconds back to milliseconds, keeping what was there when the field was not
/// touched, so that 1500 ms is not saved as 1000.
fn to_ms(seconds: u64, old: u64) -> u64 {
    if seconds == old / 1000 {
        old
    } else {
        seconds.saturating_mul(1000)
    }
}

impl Fields {
    fn new(c: &StreamConfig) -> Self {
        Self {
            name: signal(c.name.clone()),
            description: signal(c.description.clone()),
            subjects: signal(c.subjects.join("\n")),
            retention: signal(c.retention),
            storage: signal(c.storage),
            discard: signal(c.discard),
            replicas: signal(c.replicas),
            max_age_s: signal(c.max_age_ms.map(|ms| ms / 1000)),
            max_bytes: signal(c.max_bytes),
            max_messages: signal(c.max_messages),
            max_per_subject: signal(c.max_messages_per_subject),
            max_size: signal(c.max_message_size),
            duplicate_s: signal(c.duplicate_window_ms / 1000),
            allow_direct: signal(c.allow_direct),
            allow_rollup: signal(c.allow_rollup),
            deny_delete: signal(c.deny_delete),
            deny_purge: signal(c.deny_purge),
        }
    }

    fn read(self, old: &StreamConfig) -> StreamConfig {
        let some = |v: Option<u64>| v.filter(|v| *v > 0);
        StreamConfig {
            name: self.name.get_untracked().trim().to_owned(),
            description: self.description.get_untracked().trim().to_owned(),
            subjects: self
                .subjects
                .get_untracked()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            retention: self.retention.get_untracked(),
            storage: self.storage.get_untracked(),
            discard: self.discard.get_untracked(),
            replicas: self.replicas.get_untracked(),
            max_age_ms: some(self.max_age_s.get_untracked())
                .map(|s| to_ms(s, old.max_age_ms.unwrap_or(0))),
            max_bytes: some(self.max_bytes.get_untracked()),
            max_messages: some(self.max_messages.get_untracked()),
            max_messages_per_subject: some(self.max_per_subject.get_untracked()),
            max_message_size: self.max_size.get_untracked().filter(|v| *v > 0),
            duplicate_window_ms: to_ms(self.duplicate_s.get_untracked(), old.duplicate_window_ms),
            allow_direct: self.allow_direct.get_untracked(),
            allow_rollup: self.allow_rollup.get_untracked(),
            deny_delete: self.deny_delete.get_untracked(),
            deny_purge: self.deny_purge.get_untracked(),
        }
    }

    fn view(self, create: bool) -> impl View {
        let t = translations().form;
        col![
            show(
                create,
                text_input(self.name)
                    .label(t.name)
                    .hint(t.name_hint)
                    .required()
            ),
            text_input(self.description).label(t.description),
            col![
                text(t.subjects),
                multi_line_text_box(self.subjects).accessible_label(t.subjects),
                text(t.subjects_hint).caption().muted().wrap(),
            ]
            .gap(4)
            .stretch(),
            choice(
                t.retention,
                t.retention_hint,
                [Retention::Limits, Retention::Interest, Retention::WorkQueue],
                self.retention,
                retention_name,
            ),
            show(
                create,
                choice(
                    t.storage,
                    t.storage_hint,
                    [Storage::File, Storage::Memory],
                    self.storage,
                    storage_name,
                )
            ),
            choice(
                t.discard,
                t.discard_hint,
                [Discard::Old, Discard::New],
                self.discard,
                discard_name,
            ),
            number_input(self.replicas)
                .label(t.replicas)
                .hint(t.replicas_hint)
                .range(1, 5),
            number_input(self.max_age_s)
                .label(t.max_age)
                .hint(t.limit_hint),
            number_input(self.max_bytes)
                .label(t.max_bytes)
                .hint(t.limit_hint),
            number_input(self.max_messages)
                .label(t.max_messages)
                .hint(t.limit_hint),
            number_input(self.max_per_subject)
                .label(t.max_per_subject)
                .hint(t.limit_hint),
            number_input(self.max_size)
                .label(t.max_size)
                .hint(t.limit_hint),
            number_input(self.duplicate_s)
                .label(t.duplicate)
                .hint(t.duplicate_hint),
            checkbox(t.allow_direct, self.allow_direct),
            checkbox(t.allow_rollup, self.allow_rollup),
            checkbox(t.deny_delete, self.deny_delete),
            checkbox(t.deny_purge, self.deny_purge),
        ]
        .gap(12)
        .stretch()
    }
}

fn choice<T: Copy + PartialEq + 'static, const N: usize>(
    label: impl sagui::widgets::label::IntoTextSource + Copy + 'static,
    hint: impl sagui::widgets::label::IntoTextSource + 'static,
    options: [T; N],
    value: RwSignal<T>,
    name: fn(T) -> String,
) -> impl View {
    col![
        text(label),
        wrap_panel((segmented(options, value)
            .format_label(move |v| name(*v))
            .accessible_label(label),)),
        text(hint).caption().muted().wrap(),
    ]
    .gap(4)
    .stretch()
}

/// The form in a dialog. For a stream that is there it first shows what changes.
pub(crate) fn editor(
    relay: Relay,
    cluster: ClusterId,
    open: RwSignal<bool>,
    title: impl sagui::widgets::label::IntoTextSource,
    current: impl Fn() -> Option<StreamConfig> + 'static,
    done: impl Fn(String) + Copy + 'static,
) -> impl View {
    let content = move || {
        let existing = current();
        let create = existing.is_none();
        let old = existing.unwrap_or_else(|| StreamConfig {
            replicas: 1,
            allow_direct: true,
            ..StreamConfig::default()
        });
        let fields = Fields::new(&old);
        let review = signal(None::<StreamConfig>);
        let old = signal(old);
        let save = task(move |config: StreamConfig| {
            let name = config.name.clone();
            let answer = if create {
                relay.call(StreamCreate { cluster, config })
            } else {
                relay.call(StreamUpdate { cluster, config })
            };
            async move { answer.await.map(|()| name) }
        })
        .on_success(move |name| {
            open.set(false);
            done(name);
        });
        let t = translations().form;
        let form = col![
            scroll_viewer(fields.view(create)).height(400.0),
            show(create, failure(save)),
            dialog_buttons((
                button(translations().common.cancel).on_click(move || open.set(false)),
                button(if create { t.create } else { t.review })
                    .primary()
                    .busy(move || save.busy())
                    .on_click(move || {
                        let config = old.with_untracked(|old| fields.read(old));
                        if create {
                            save.run(config);
                        } else {
                            review.set(Some(config));
                        }
                    }),
            )),
        ]
        .gap(12)
        .stretch();
        let confirmation = dyn_view(
            move || review.get(),
            move |new| match new {
                None => spacer().boxed(),
                Some(new) => old
                    .with_untracked(|old| reviewed(relay, old, new, review, save))
                    .boxed(),
            },
        );
        either(move || review.get().is_none(), form, confirmation)
    };
    dialog(open, content).title(title)
}

fn reviewed(
    relay: Relay,
    old: &StreamConfig,
    new: &StreamConfig,
    review: RwSignal<Option<StreamConfig>>,
    save: Action<StreamConfig, String>,
) -> impl View + use<> {
    let t = translations().form;
    let changes = changes(relay, old, new);
    let warnings: Vec<String> = warnings(old, new).into_iter().map(warning_text).collect();
    let nothing = changes.is_empty();
    let rows = vstack(
        changes
            .into_iter()
            .map(|change| {
                col![
                    text(change.name).bold(),
                    text(format!("{}: {}", t.old.get(), change.old))
                        .muted()
                        .wrap(),
                    text(format!("{}: {}", t.new.get(), change.new)).wrap(),
                ]
                .gap(2)
                .stretch()
            })
            .collect::<Vec<_>>(),
    )
    .gap(10)
    .stretch();
    let warned = (!warnings.is_empty()).then(|| {
        info_bar(warnings.join(" "))
            .title(translations().warn.title)
            .warning()
    });
    let new = new.clone();
    col![
        show(nothing, text(t.no_changes)),
        scroll_viewer(rows).height(320.0),
        vstack(warned.into_iter().collect::<Vec<_>>()).stretch(),
        failure(save),
        dialog_buttons((
            button(t.back).on_click(move || review.set(None)),
            button(t.save)
                .primary()
                .enabled(!nothing)
                .busy(move || save.busy())
                .on_click(move || save.run(new.clone())),
        )),
    ]
    .gap(12)
    .stretch()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> StreamConfig {
        StreamConfig {
            max_age_ms: Some(1500),
            max_messages: Some(100),
            ..StreamConfig::default()
        }
    }

    #[test]
    fn only_what_can_discard_is_warned_about() {
        let old = config();
        assert!(warnings(&old, &old).is_empty());
        let more = StreamConfig {
            max_age_ms: None,
            max_messages: Some(200),
            ..old.clone()
        };
        assert!(warnings(&old, &more).is_empty());
        let less = StreamConfig {
            max_age_ms: Some(1000),
            max_bytes: Some(10),
            max_messages: Some(99),
            max_messages_per_subject: Some(1),
            ..old.clone()
        };
        assert_eq!(
            warnings(&old, &less),
            [
                Warning::Age,
                Warning::Bytes,
                Warning::Messages,
                Warning::PerSubject
            ]
        );
    }

    #[test]
    fn a_field_left_alone_keeps_its_milliseconds() {
        assert_eq!(to_ms(1, 1500), 1500);
        assert_eq!(to_ms(2, 1500), 2000);
    }
}
