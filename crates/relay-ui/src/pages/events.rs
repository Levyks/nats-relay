//! What happens in the cluster, newest first, as it comes.

use crate::Relay;
use crate::monitor_parts as parts;
use crate::parts::interrupted;
use crate::parts::{CARD_END, inset, page, title_row};
use relay_api::monitor::{Event, EventPage, Problem, Severity};
use relay_api::{ClusterId, Listen, LiveEvent};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/events/en.toml",
    pt_br: "locales/events/pt-BR.toml",
}

/// The most events the screen keeps.
const KEPT: usize = 1000;
/// How many are asked for when the page opens.
const FIRST: u32 = 500;

/// What happened. Relay's own events are said in the language of the user, from
/// their kind and what they carry; those of NATS as the backend wrote them.
fn summary(relay: Relay, event: &Event) -> String {
    let t = translations().relay;
    let problem = || {
        let problem: Problem = serde_json::from_str(event.json.as_deref()?).ok()?;
        let about = parts::about(&problem.about);
        Some((about, parts::trouble(relay, &problem)))
    };
    let said = match event.kind.as_str() {
        "relay.connection.lost" => Some(t.lost.get().to_string()),
        "relay.connection.restored" => Some(t.restored.get().to_string()),
        "relay.problem.began" => problem().map(|(about, what)| t.began(about, what).get()),
        "relay.problem.ended" => problem().map(|(about, what)| t.ended(about, what).get()),
        _ => None,
    };
    said.unwrap_or_else(|| event.summary.clone())
}

/// Puts `new` among `all`, newest first, each once.
fn merge(all: &mut Vec<Event>, new: Vec<Event>) {
    for event in new {
        // Ids count up, so the place is found by them.
        if let Err(at) = all.binary_search_by(|e| event.id.cmp(&e.id)) {
            all.insert(at, event);
        }
    }
    all.truncate(KEPT);
}

pub(crate) fn screen(relay: Relay, cluster: ClusterId) -> impl View {
    let t = translations();
    let events = signal(Vec::<Event>::new());
    let lost = signal(0u64);
    let broken = signal(false);
    let least = signal(Severity::Info);
    let selected = signal(None::<u64>);
    relay.listen(Listen::Events { cluster }, 512, move |batch| {
        let mut left_out = batch.dropped();
        let mut new = Vec::new();
        for event in batch {
            match event {
                LiveEvent::Event(event) => new.push(event),
                LiveEvent::Dropped { count } => left_out += count,
                LiveEvent::Interrupted => broken.set(true),
                _ => {}
            }
        }
        if left_out > 0 {
            lost.update(|n| *n += left_out);
        }
        if !new.is_empty() {
            events.update(|all| merge(all, new));
        }
    });
    let first = load(move || {
        relay.call(EventPage {
            cluster,
            before: None,
            limit: FIRST,
        })
    });
    Effect::new(move || {
        if let Some(page) = first.value() {
            events.update(|all| merge(all, page));
        }
    });
    let columns = vec![
        Column::computed(t.time, move |e: &Event| parts::clock(relay, e.at))
            .id("time")
            .width(120.0),
        Column::view(t.severity, |row: Row<Event>| {
            let severity = row.try_with(|e| e.severity).unwrap_or(Severity::Info);
            parts::severity(severity)
        })
        .id("severity")
        .width(120.0)
        .hide_below(520),
        Column::computed(t.what, move |e: &Event| summary(relay, e))
            .id("what")
            .min_width(160.0)
            .flex(1.0)
            .wrap(),
        Column::computed(t.about, |e: &Event| parts::about(&e.about))
            .id("about")
            .width(240.0)
            .hide_below(820),
    ];
    let list = table(events, |e: &Event| e.id)
        .columns(columns)
        .format_label(move |e| summary(relay, e))
        .filter(move |e| e.severity >= least.get())
        .selected(selected)
        .row_lines()
        .max_rows(14)
        .frameless()
        .edge_padding(7.0)
        .corner_radii(CARD_END)
        .cell_padding(10.0)
        .empty(move || {
            text(move || {
                if events.with(Vec::is_empty) {
                    t.none.get()
                } else {
                    t.filtered.get()
                }
                .to_string()
            })
            .muted()
        })
        .accessible_label(t.title);
    let chosen = memo(move || {
        let id = selected.get()?;
        events.with(|all| all.iter().find(|e| e.id == id).cloned())
    });
    let detail = dyn_view(
        move || {
            (
                chosen.get(),
                relay.locale.with(|l| l.formats().language_tag.clone()),
            )
        },
        move |(event, _)| match event {
            Some(event) => one(relay, cluster, selected, event).boxed(),
            None => text(translations().pick).muted().wrap().boxed(),
        },
    );
    let severities = move || {
        segmented([Severity::Info, Severity::Warning, Severity::Danger], least)
            .format_label(move |s| {
                match s {
                    Severity::Info => t.all,
                    Severity::Warning => t.warnings,
                    Severity::Danger => t.serious,
                }
                .get()
                .to_string()
            })
            .accessible_label(t.filter)
    };
    page(
        col![
            title_row(560.0, move || text(t.title).title(), severities),
            text(t.watched).muted().wrap(),
            parts::scope_note(relay, cluster),
            show(
                move || first.error().is_some(),
                info_bar(move || first.error().unwrap_or_default())
                    .title(t.failed)
                    .warning(),
            ),
            interrupted(broken),
            show(
                move || lost.get() > 0,
                info_bar(move || t.lost(parts::count(relay, lost.get())).get()).warning(),
            ),
            card(inset(list)).padding(Insets::uniform(0.0)),
            card(detail),
        ]
        .gap(16)
        .stretch(),
    )
}

fn one(
    relay: Relay,
    cluster: ClusterId,
    selected: RwSignal<Option<u64>>,
    event: &Event,
) -> impl View + use<> {
    let t = translations();
    let json = match &event.json {
        Some(json) => code_box(json.clone())
            .language(sagui::widgets::syntax::JSON)
            .read_only(true)
            .accessible_label(t.detail)
            .height(220.0)
            .boxed(),
        None => col![].boxed(),
    };
    col![
        wrap_panel((
            parts::severity(event.severity),
            parts::about_link(relay, cluster, &event.about),
            text(parts::clock(relay, event.at)).muted(),
            button(t.close).on_click(move || selected.set(None)),
        ))
        .gap(10)
        .align_controls(),
        text(summary(relay, event)).wrap().selectable(true),
        text(format!("{}: {}", t.kind.get(), event.kind))
            .caption()
            .muted()
            .wrap(),
        json,
    ]
    .gap(8)
    .stretch()
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_api::Time;
    use relay_api::monitor::Subject;

    #[test]
    fn events_merge_newest_first_and_once() {
        let event = |id| Event {
            id,
            at: Time(0),
            severity: Severity::Info,
            about: Subject::Cluster,
            kind: String::new(),
            summary: String::new(),
            json: None,
        };
        let mut all = vec![event(3), event(1)];
        merge(&mut all, vec![event(2), event(3), event(4)]);
        let ids: Vec<u64> = all.iter().map(|e| e.id).collect();
        assert_eq!(ids, [4, 3, 2, 1]);
        merge(&mut all, (5..2000).map(event).collect());
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0].id, 1999);
    }
}
