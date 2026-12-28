//! What the pages about the state of a cluster say in the same way.

use crate::{Page, Relay, Route, StreamTab};
use relay_api::monitor::{Problem, ScopeGet, Severity, Subject, Trouble};
use relay_api::{ClusterId, Time};
use sagui::prelude::*;

sagui_i18n::load! {
    en: "locales/monitor/en.toml",
    pt_br: "locales/monitor/pt-BR.toml",
}

/// A whole number with its thousands apart. Tracked.
pub(crate) fn count(relay: Relay, value: u64) -> String {
    relay
        .locale
        .with(|l| l.formats().integer(value.min(i64::MAX as u64) as i64))
}

/// A number with at most `decimals`. Tracked.
pub(crate) fn number(relay: Relay, value: f64, decimals: usize) -> String {
    relay.locale.with(|l| l.formats().number(value, decimals))
}

/// Bytes in the unit that keeps the number short. Tracked.
pub(crate) fn bytes(relay: Relay, value: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = value;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 0 && value < 100.0);
    format!("{} {}", number(relay, value, decimals), UNITS[unit])
}

pub(crate) fn per_second(text: String) -> String {
    translations().unit.per_second(text).get()
}

pub(crate) fn now() -> Time {
    let since = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default();
    Time(since.as_millis() as i64)
}

/// How long something has lasted.
pub(crate) fn lasted(since: Time) -> String {
    let t = translations().time;
    let seconds = ((now().0 - since.0) / 1000).max(0) as u64;
    match seconds {
        0..60 => t.seconds(seconds).get(),
        60..3600 => t.minutes(seconds / 60).get(),
        3600..86400 => t.hours(seconds / 3600, seconds % 3600 / 60).get(),
        _ => t.days(seconds / 86400, seconds % 86400 / 3600).get(),
    }
}

/// The time of day, as the language writes it.
pub(crate) fn clock(relay: Relay, at: Time) -> String {
    let (h, m, s) = crate::parts::time_of_day(at);
    let time = relay
        .locale
        .with(|l| l.formats().format_time(h, m, Some(s)));
    translations()
        .time
        .zoned(time, crate::parts::zone_name(at))
        .get()
}

/// That some servers did not answer, with the reason of each. Nothing when all did.
pub(crate) fn partial(
    answered: impl Fn() -> usize + 'static,
    missing: impl Fn() -> Vec<(String, String)> + 'static,
) -> impl View {
    let both = memo(move || (answered(), missing()));
    dyn_view(
        move || both.get(),
        |(answered, missing)| {
            let t = translations().partial;
            if missing.is_empty() {
                return col![].boxed();
            }
            // A reason without a name is about the source, not about a server.
            let named = missing.iter().filter(|m| !m.0.is_empty()).count();
            let mut lines = Vec::new();
            if named > 0 {
                lines.push(t.servers(*answered, *answered + named).get());
            }
            for (name, reason) in missing {
                let reason = crate::words::shown(reason);
                lines.push(if name.is_empty() {
                    reason
                } else {
                    format!("{name}: {reason}")
                });
            }
            info_bar(lines.join("\n")).title(t.title).warning().boxed()
        },
    )
}

pub(crate) fn severity(severity: Severity) -> impl View {
    let t = translations().severity;
    match severity {
        Severity::Info => badge(t.info),
        Severity::Warning => badge(t.warning).warning(),
        Severity::Danger => badge(t.danger).danger(),
    }
}

/// What something is about, in words.
pub(crate) fn about(subject: &Subject) -> String {
    let t = translations().about;
    match subject {
        Subject::Cluster => t.cluster.get().to_string(),
        Subject::Server { name, .. } => t.server(name.clone()).get(),
        Subject::Connection { name, cid, .. } => {
            let name = if name.is_empty() {
                cid.to_string()
            } else {
                name.clone()
            };
            t.connection(name).get()
        }
        Subject::Stream { name } => t.stream(name.clone()).get(),
        Subject::Consumer { stream, name } => t.consumer(stream.clone(), name.clone()).get(),
        Subject::Bucket { name } => t.bucket(name.clone()).get(),
    }
}

/// The page of what something is about, where it has one.
pub(crate) fn page_of(subject: &Subject) -> Option<Page> {
    Some(match subject {
        Subject::Cluster => return None,
        Subject::Server { name, .. } => Page::Server(name.clone()),
        Subject::Connection { server, cid, .. } => Page::Connection(server.clone(), *cid),
        Subject::Stream { name } => Page::Stream(name.clone(), StreamTab::Overview),
        Subject::Consumer { stream, name } => Page::Consumer(stream.clone(), name.clone()),
        Subject::Bucket { name } => Page::Bucket(name.clone(), None),
    })
}

/// A link to what something is about, or its name alone.
pub(crate) fn about_link(relay: Relay, cluster: ClusterId, subject: &Subject) -> AnyView {
    let words = about(subject);
    match page_of(subject) {
        Some(page) => link(words, relay.router, Route::Cluster(cluster, page)).boxed(),
        None => text(words).bold().boxed(),
    }
}

/// The problem as a sentence. Tracked for the language.
pub(crate) fn trouble(relay: Relay, problem: &Problem) -> String {
    let t = translations().trouble;
    match &problem.what {
        Trouble::AckLimit { limit } => t
            .ack_limit(sagui_i18n::grouped((*limit).max(0) as u64))
            .get(),
        Trouble::BacklogGrowing {
            pending,
            per_second,
        } => t
            .backlog(count(relay, *pending), number(relay, *per_second, 1))
            .get(),
        Trouble::ReplicaBehind { server, lag } => t
            .replica_behind(sagui_i18n::grouped(*lag), server.clone())
            .get(),
        Trouble::ReplicaOffline { server } => t.replica_offline(server.clone()).get(),
        Trouble::NoLeader => t.no_leader.get().to_string(),
        Trouble::StorageAlmostFull { used, limit } => {
            let percent = used.saturating_mul(100) / (*limit).max(1);
            t.storage(
                percent,
                bytes(relay, *used as f64),
                bytes(relay, *limit as f64),
            )
            .get()
        }
        Trouble::SlowConsumer { count: n } => t.slow_consumer(sagui_i18n::grouped(*n)).get(),
        Trouble::ServerUnreachable { error } => t.unreachable(crate::words::shown(error)).get(),
    }
}

/// Says where the connections on the page are those of one account alone.
pub(crate) fn scope_note(relay: Relay, cluster: ClusterId) -> impl View {
    let scope = load(move || relay.call(ScopeGet { cluster }));
    let account = memo(move || scope.value().flatten());
    dyn_view(
        move || account.get(),
        |account| match account {
            Some(account) => info_bar(translations().scope.only(account.clone())).boxed(),
            None => col![].boxed(),
        },
    )
}

/// One fact: its name, and under or beside it what it is.
pub(crate) fn fact(
    name: impl sagui::widgets::label::IntoTextSource,
    value: impl View + 'static,
) -> impl View {
    col![text(name).caption().muted(), value].gap(2)
}

/// Facts in as many columns as there is room for.
pub(crate) fn facts(all: Vec<AnyView>) -> impl View {
    let spaced: Vec<AnyView> = all
        .into_iter()
        .map(|one| border(one).min_width(150.0).boxed())
        .collect();
    wrap_panel(spaced).gap(24)
}
