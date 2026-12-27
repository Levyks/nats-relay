//! Who gets a message on a subject, and the tree of the subjects Relay knows.

use super::connections::{self, SCAN};
use super::problems::{ConsumerFact, StreamFact};
use super::sources::{Ask, Endpoint, ask, check_id};
use super::{js, parse};
use crate::Result;
use crate::hub::Nats;
use futures_util::{StreamExt, stream};
use relay_api::ApiError;
use relay_api::monitor::{Reach, ReachSubscription, SubjectNode};
use relay_decode::subject;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

/// The most subscriptions, and streams and consumers, of one answer.
const FOUND: usize = 500;
/// How many connections are looked up to name their subscriptions.
const NAMED: usize = 100;
const SUBSZ: u32 = 1024;
/// The most nodes of one level of the tree.
pub(crate) const NODES: usize = 500;
/// Connections and subjects that the tree is built from.
const TREE_SCAN: usize = 5_000;
const PATTERNS: usize = 20_000;

/// The account of Relay's own connection. Subjects of others are not the same
/// subjects, and not for this caller to see.
async fn account(nats: &Nats) -> Option<String> {
    let answer = tokio::time::timeout(
        Duration::from_millis(700),
        nats.client.request("$SYS.REQ.USER.INFO", "".into()),
    );
    if let Ok(Ok(message)) = answer.await {
        let value: serde_json::Value = serde_json::from_slice(&message.payload).ok()?;
        let account = parse::text(value.get("data")?, "account");
        return (!account.is_empty()).then_some(account);
    }
    // Before 2.10 the server does not say; monitoring may.
    let options = Ask {
        auth: true,
        limit: 1,
        cid: Some(nats.client.server_info().client_id),
        ..Ask::default()
    };
    let server = nats.client.server_info().server_id;
    check_id(&server).ok()?;
    let answers = ask(nats, Endpoint::Connz, &options, Some(&server), 1);
    let answers = answers.await.ok()?;
    let (.., value) = answers.values.first()?;
    let account = parse::text(parse::list(value, "connections").first()?, "account");
    (!account.is_empty()).then_some(account)
}

struct Subs {
    found: Vec<ReachSubscription>,
    complete: bool,
}

/// From `subsz`, which answers for one subject without reading every connection.
async fn by_subsz(
    nats: &Nats,
    subject: &str,
    account: Option<&str>,
    names: &HashMap<String, String>,
) -> Result<Subs> {
    let options = Ask {
        test: Some(subject.to_owned()),
        limit: SUBSZ,
        ..Ask::default()
    };
    let answers = ask(nats, Endpoint::Subsz, &options, None, names.len()).await?;
    let mut complete = answers.missing.is_empty() && account.is_some();
    let mut matches = Vec::new();
    for (server, _, value) in &answers.values {
        let rows = parse::list(value, "subscriptions_list");
        complete &= parse::number(value, "total") <= rows.len() as u64;
        for row in rows {
            let pattern = parse::text(row, "subject");
            let cid = parse::number(row, "cid");
            let of = parse::text(row, "account");
            let other = !of.is_empty() && account.is_some_and(|own| own != of);
            // The filter again: a server that does not know `test` sends all.
            if cid > 0 && !other && subject::matches(&pattern, subject) {
                let sure = !of.is_empty();
                matches.push((server.clone(), cid, parse::subscription(row), sure));
            }
        }
    }
    complete &= matches.len() <= FOUND;
    matches.truncate(FOUND);
    let mut wanted: Vec<(String, u64)> = matches.iter().map(|m| (m.0.clone(), m.1)).collect();
    wanted.sort();
    wanted.dedup();
    wanted.truncate(NAMED);
    let lookups = wanted.into_iter().map(|(server, cid)| async move {
        let options = Ask {
            auth: true,
            limit: 1,
            cid: Some(cid),
            ..Ask::default()
        };
        let answers = ask(nats, Endpoint::Connz, &options, Some(&server), 1).await;
        let row = answers.ok().and_then(|a| {
            let (.., value) = a.values.into_iter().next()?;
            parse::list(&value, "connections").first().cloned()
        });
        ((server, cid), row)
    });
    let connections: HashMap<_, _> = stream::iter(lookups).buffer_unordered(16).collect().await;
    let mut found = Vec::new();
    for (server, cid, sub, sure) in matches {
        let row = connections
            .get(&(server.clone(), cid))
            .and_then(Option::as_ref);
        let of = row
            .map(|row| parse::text(row, "account"))
            .unwrap_or_default();
        match account {
            Some(own) if !of.is_empty() && of != own => continue,
            // Nothing says whose it is, so it is left out.
            Some(_) if of.is_empty() && !sure => {
                complete = false;
                continue;
            }
            _ => {}
        }
        found.push(ReachSubscription {
            pattern: sub.subject,
            queue: sub.queue,
            name: row.map(|row| parse::text(row, "name")).unwrap_or_default(),
            server: names.get(&server).cloned().unwrap_or(server),
            cid,
        });
    }
    Ok(Subs { found, complete })
}

/// From the subscriptions of every connection.
async fn by_connections(
    nats: &Nats,
    subject: &str,
    account: Option<&str>,
    names: &HashMap<String, String>,
) -> Result<Subs> {
    let options = Ask {
        auth: true,
        subjects: true,
        detail: true,
        ..Ask::default()
    };
    let scan = connections::scan(nats, options, None, names, usize::MAX, SCAN).await?;
    let mut complete =
        scan.missing.is_empty() && scan.total <= scan.rows.len() as u64 && account.is_some();
    let mut found = Vec::new();
    for c in scan.rows {
        if account.is_some_and(|own| c.account != own) {
            continue;
        }
        // Only the first of a connection's subscriptions are kept.
        complete &= c.subscriptions.len() as u32 >= c.subscription_count;
        for s in c.subscriptions {
            if subject::matches(&s.subject, subject) {
                found.push(ReachSubscription {
                    pattern: s.subject,
                    queue: s.queue,
                    server: c.server_name.clone(),
                    cid: c.cid,
                    name: c.name.clone(),
                });
            }
        }
    }
    complete &= found.len() <= FOUND;
    found.truncate(FOUND);
    Ok(Subs { found, complete })
}

/// Pairs of a stream, and its pattern or the name of a consumer.
type Names = Vec<(String, String)>;

/// The streams that would store it, and their consumers that would deliver it.
pub(crate) fn stored(
    streams: &[StreamFact],
    consumers: &[ConsumerFact],
    subject: &str,
) -> (Names, Names) {
    let matching: Vec<(String, String)> = streams
        .iter()
        .filter_map(|s| {
            let pattern = s.subjects.iter().find(|p| subject::matches(p, subject))?;
            Some((s.name.clone(), pattern.clone()))
        })
        .take(FOUND)
        .collect();
    let delivering = consumers
        .iter()
        .filter(|c| matching.iter().any(|(stream, _)| *stream == c.stream))
        .filter(|c| c.filters.is_empty() || c.filters.iter().any(|f| subject::matches(f, subject)))
        .map(|c| (c.stream.clone(), c.name.clone()))
        .take(FOUND)
        .collect();
    (matching, delivering)
}

pub(crate) async fn reach(
    nats: &Nats,
    subject: &str,
    names: &HashMap<String, String>,
    expected: usize,
) -> Result<Reach> {
    let subject = subject.trim();
    if !subject::is_literal(subject) || subject.len() > 1024 {
        return Err(ApiError::Invalid(
            "Enter one subject, without wildcards, such as orders.eu.new.".into(),
        ));
    }
    let account = account(nats).await;
    let account = account.as_deref();
    let subs = match by_subsz(nats, subject, account, names).await {
        Ok(subs) => Some(subs),
        Err(_) => by_connections(nats, subject, account, names).await.ok(),
    };
    let mut complete = subs.as_ref().is_some_and(|s| s.complete);
    // Over monitoring addresses, a server without one is not seen.
    complete &= expected == 0 || names.len() >= expected;
    let (streams, consumers) = match js::listing(nats).await {
        Ok(listing) => {
            complete &= listing.all_streams && listing.all_consumers;
            stored(&listing.streams, &listing.consumers, subject)
        }
        Err(ApiError::Unavailable(_)) => Default::default(),
        Err(_) => {
            complete = false;
            Default::default()
        }
    };
    Ok(Reach {
        subscriptions: subs.map(|s| s.found).unwrap_or_default(),
        streams,
        consumers,
        complete,
    })
}

/// Subjects that say nothing about the application: replies and the server's own.
fn hidden(pattern: &str) -> bool {
    ["_INBOX.", "_R_.", "$SYS.", "$JS.API.", "$JSC."]
        .iter()
        .any(|p| pattern.starts_with(p))
}

/// The nodes under `under`, from subscriptions (`None`) and stream subjects.
pub(crate) fn level(
    patterns: &[(String, Option<String>)],
    under: Option<&str>,
) -> Vec<SubjectNode> {
    struct Node {
        children: bool,
        subscriptions: u32,
        streams: BTreeSet<String>,
    }
    let under: Vec<&str> = under.map_or(Vec::new(), |u| u.split('.').collect());
    let mut nodes: BTreeMap<&str, Node> = BTreeMap::new();
    for (pattern, stream) in patterns {
        let mut tokens = pattern.split('.');
        if !under.iter().all(|t| tokens.next() == Some(*t)) {
            continue;
        }
        let Some(token) = tokens.next() else {
            continue;
        };
        let node = nodes.entry(token).or_insert(Node {
            children: false,
            subscriptions: 0,
            streams: BTreeSet::new(),
        });
        node.children |= tokens.next().is_some();
        match stream {
            Some(stream) if node.streams.len() < 5 => {
                node.streams.insert(stream.clone());
            }
            Some(_) => {}
            None => node.subscriptions = node.subscriptions.saturating_add(1),
        }
    }
    let nodes = nodes.into_iter().take(NODES).map(|(token, node)| {
        let mut path = under.clone();
        path.push(token);
        SubjectNode {
            path: path.join("."),
            token: token.to_owned(),
            children: node.children,
            subscriptions: node.subscriptions,
            streams: node.streams.into_iter().collect(),
        }
    });
    nodes.collect()
}

pub(crate) async fn tree(
    nats: &Nats,
    under: Option<&str>,
    names: &HashMap<String, String>,
    listing: Option<&js::Listing>,
) -> Result<Vec<SubjectNode>> {
    let mut patterns = Vec::new();
    let streams = match listing {
        Some(listing) => Some(listing.streams.clone()),
        None => js::streams(nats).await.ok().map(|s| s.0),
    };
    for stream in streams.iter().flatten() {
        for subject in &stream.subjects {
            patterns.push((subject.clone(), Some(stream.name.clone())));
        }
    }
    let account = account(nats).await;
    let options = Ask {
        auth: true,
        subjects: true,
        ..Ask::default()
    };
    let scan = connections::scan(nats, options, None, names, usize::MAX, TREE_SCAN).await;
    let scan = match scan {
        Ok(scan) => scan.rows,
        // The streams alone are still a tree.
        Err(ApiError::Unavailable(_)) if streams.is_some() => Vec::new(),
        Err(error) => return Err(error),
    };
    let own = scan
        .iter()
        .filter(|c| account.as_ref().is_none_or(|own| c.account == *own));
    let subscriptions = own
        .flat_map(|c| &c.subscriptions)
        .filter(|s| !hidden(&s.subject))
        .take(PATTERNS)
        .map(|s| (s.subject.clone(), None));
    patterns.extend(subscriptions);
    Ok(level(&patterns, under))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_and_consumers_of_a_subject() {
        let stream = |name: &str, subject: &str| StreamFact {
            name: name.into(),
            subjects: vec![subject.into()],
            ..Default::default()
        };
        let consumer = |stream: &str, name: &str, filters: &[&str]| ConsumerFact {
            stream: stream.into(),
            name: name.into(),
            filters: filters.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        };
        let streams = [stream("ORDERS", "orders.>"), stream("LOGS", "logs.*")];
        let consumers = [
            consumer("ORDERS", "all", &[]),
            consumer("ORDERS", "eu", &["orders.eu.*"]),
            consumer("ORDERS", "us", &["orders.us.*"]),
            consumer("LOGS", "all", &[]),
        ];
        let (found, delivering) = stored(&streams, &consumers, "orders.eu.new");
        assert_eq!(found, [("ORDERS".to_owned(), "orders.>".to_owned())]);
        let names: Vec<&str> = delivering.iter().map(|c| c.1.as_str()).collect();
        assert_eq!(names, ["all", "eu"]);
    }

    #[test]
    fn one_level_of_the_tree() {
        let patterns = [
            ("orders.>".to_owned(), Some("ORDERS".to_owned())),
            ("orders.eu".to_owned(), None),
            ("orders.eu".to_owned(), None),
            ("sensors.*.reading".to_owned(), None),
        ];
        let roots = level(&patterns, None);
        let tokens: Vec<&str> = roots.iter().map(|n| n.token.as_str()).collect();
        assert_eq!(tokens, ["orders", "sensors"]);
        assert_eq!(roots[0].subscriptions, 2);
        assert_eq!(roots[0].streams, ["ORDERS"]);
        let under = level(&patterns, Some("orders"));
        let tokens: Vec<&str> = under.iter().map(|n| n.token.as_str()).collect();
        assert_eq!(tokens, [">", "eu"]);
        assert_eq!(under[1].path, "orders.eu");
        assert!(!under[1].children);
        assert!(
            level(&patterns, Some("sensors.*"))[0]
                .path
                .ends_with("reading")
        );
        assert!(level(&patterns, Some("none")).is_empty());
    }
}
