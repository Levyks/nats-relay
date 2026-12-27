//! Connections of all servers as one list, with limits that hold also where there
//! are 50,000 of them.

use super::parse;
use super::sources::{Ask, Endpoint, ask};
use crate::Result;
use crate::hub::Nats;
use relay_api::ApiError;
use relay_api::monitor::{Connection, ConnectionOrder, ConnectionPage};
use std::collections::HashMap;

/// What NATS gives in one answer.
const CHUNK: u32 = 1024;
/// The most connections that are read to search or order them here.
pub(crate) const SCAN: usize = 20_000;
/// The most rows of one page.
const PAGE: u32 = 500;

#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub rows: Vec<Connection>,
    /// As the servers count them, of which `rows` may be only a part.
    pub total: u64,
    pub missing: Vec<(String, String)>,
    /// A server sent connections of another account than the one asked for, so
    /// `total` counts them too. They are not in `rows`.
    pub foreign: bool,
}

/// Reads page after page from every server, until each gave `depth` rows or there
/// is nothing more, and no more than `budget` in all.
pub(crate) async fn scan(
    nats: &Nats,
    mut options: Ask,
    server: Option<&str>,
    names: &HashMap<String, String>,
    depth: usize,
    budget: usize,
) -> Result<Scan> {
    let mut out = Scan::default();
    let mut totals: HashMap<String, u64> = HashMap::new();
    let mut offset = 0;
    loop {
        options.offset = offset as u64;
        options.limit = CHUNK.min((depth - offset).max(1) as u32);
        let answers = ask(nats, Endpoint::Connz, &options, server, names.len()).await?;
        if offset == 0 {
            out.missing = answers.missing;
        }
        let mut more = false;
        for (id, name, value) in &answers.values {
            let name = names.get(id).unwrap_or(name);
            let rows = parse::list(value, "connections");
            let total = parse::number(value, "total");
            totals.insert(id.clone(), total);
            more |= total > (offset + rows.len()) as u64 && !rows.is_empty();
            for row in rows {
                let row = parse::connection(row, (id, name));
                // Asked of NATS, and checked here too.
                if options.account.as_ref().is_some_and(|a| *a != row.account) {
                    out.foreign = true;
                } else {
                    out.rows.push(row);
                }
            }
        }
        offset += options.limit as usize;
        if !more || offset >= depth || out.rows.len() >= budget {
            break;
        }
    }
    out.rows.truncate(budget);
    out.total = totals.values().sum();
    Ok(out)
}

/// Every word, somewhere in what a connection is known by.
fn found(connection: &Connection, words: &[String]) -> bool {
    let c = connection;
    let fields = [&c.name, &c.ip, &c.user, &c.account, &c.lang, &c.server_name];
    words.iter().all(|word| {
        let has = |text: &String| text.to_lowercase().contains(word);
        fields.into_iter().any(has)
            || c.cid.to_string() == *word
            || c.subscriptions.iter().any(|s| has(&s.subject))
    })
}

fn order(rows: &mut [Connection], by: ConnectionOrder) {
    use ConnectionOrder::*;
    rows.sort_by(|a, b| {
        let first = match by {
            // Unnamed ones last.
            Name => (a.name.is_empty(), a.name.to_lowercase())
                .cmp(&(b.name.is_empty(), b.name.to_lowercase())),
            Newest => b.started.cmp(&a.started),
            Subscriptions => b.subscription_count.cmp(&a.subscription_count),
            Pending => b.pending_bytes.cmp(&a.pending_bytes),
            InMsgs => b.in_msgs.cmp(&a.in_msgs),
            OutMsgs => b.out_msgs.cmp(&a.out_msgs),
            Rtt => b.rtt_us.cmp(&a.rtt_us),
        };
        first.then_with(|| (&a.server, a.cid).cmp(&(&b.server, b.cid)))
    });
}

/// The page asked for, out of what was read, and how many matched.
pub(crate) fn arrange(
    mut rows: Vec<Connection>,
    search: &str,
    by: ConnectionOrder,
    offset: u64,
    limit: u32,
) -> (Vec<Connection>, u64) {
    let words: Vec<String> = search.split_whitespace().map(str::to_lowercase).collect();
    rows.retain(|row| found(row, &words));
    order(&mut rows, by);
    let matched = rows.len() as u64;
    let rows = rows
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .map(|mut row| {
            // A list shows how many; the page of one connection shows which.
            row.subscriptions.clear();
            row
        });
    (rows.collect(), matched)
}

/// How NATS calls an order that it can do itself.
fn server_order(by: ConnectionOrder) -> Option<&'static str> {
    use ConnectionOrder::*;
    match by {
        Subscriptions => Some("subs"),
        Pending => Some("pending"),
        InMsgs => Some("msgs_from"),
        OutMsgs => Some("msgs_to"),
        Rtt => Some("rtt"),
        Name | Newest => None,
    }
}

pub(crate) struct Query<'a> {
    pub search: &'a str,
    pub server: Option<&'a str>,
    /// Narrows everything to this account.
    pub account: Option<&'a str>,
    pub closed: bool,
    pub order: ConnectionOrder,
    pub offset: u64,
    pub limit: u32,
}

pub(crate) async fn page(
    nats: &Nats,
    names: &HashMap<String, String>,
    query: Query<'_>,
) -> Result<(ConnectionPage, Vec<(String, String)>)> {
    let limit = query.limit.clamp(1, PAGE);
    let depth = (query.offset as usize).saturating_add(limit as usize);
    let searching = !query.search.trim().is_empty();
    let sort = server_order(query.order).filter(|_| !searching && depth <= SCAN);
    let options = |sort, subjects| Ask {
        sort,
        subjects,
        auth: true,
        closed: query.closed,
        account: query.account.map(str::to_owned),
        ..Ask::default()
    };
    let sorted = match sort {
        // Each server's first rows of the order hold the first rows of all.
        Some(sort) => {
            let options = options(Some(sort), false);
            match scan(nats, options, query.server, names, depth, SCAN).await {
                // Where the server did not filter, its order holds others too.
                Ok(scan) => (!scan.foreign).then_some(scan),
                // An older server does not know every order.
                Err(ApiError::Unavailable(error)) if error.contains("sort") => None,
                Err(error) => return Err(error),
            }
        }
        None => None,
    };
    let (scan, served) = match sorted {
        Some(scan) => (scan, true),
        None => {
            let options = options(None, searching);
            let scan = scan(nats, options, query.server, names, usize::MAX, SCAN).await?;
            (scan, false)
        }
    };
    let read = scan.rows.len() as u64;
    let (rows, matched) = arrange(scan.rows, query.search, query.order, query.offset, limit);
    let (total, unseen) = if served {
        (scan.total, 0)
    } else {
        let unseen = scan.total.saturating_sub(read);
        let total = if searching || scan.foreign {
            matched
        } else {
            scan.total
        };
        (total, unseen)
    };
    Ok((
        ConnectionPage {
            rows,
            total,
            unseen,
        },
        scan.missing,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn connection(server: &str, cid: u64, name: &str, out: u64) -> Connection {
        parse::connection(
            &json!({"cid": cid, "name": name, "out_msgs": out, "ip": "10.0.0.1",
                    "subscriptions_list": [format!("orders.{cid}")]}),
            (server, server),
        )
    }

    #[test]
    fn several_servers_merge_into_one_list() {
        let rows = vec![
            connection("A", 1, "beta", 5),
            connection("A", 2, "", 50),
            connection("B", 1, "Alpha", 20),
            connection("B", 2, "gamma", 1),
        ];
        let names = |search: &str, by, offset, limit| {
            let (page, matched) = arrange(rows.clone(), search, by, offset, limit);
            let names: Vec<String> = page.into_iter().map(|c| c.name).collect();
            (names, matched)
        };
        use ConnectionOrder::*;
        assert_eq!(names("", Name, 0, 10).0, ["Alpha", "beta", "gamma", ""]);
        assert_eq!(
            names("", Name, 1, 2),
            (vec!["beta".into(), "gamma".into()], 4)
        );
        assert_eq!(names("", OutMsgs, 0, 2).0, ["", "Alpha"]);
        assert_eq!(names("ALPH", Name, 0, 10), (vec!["Alpha".into()], 1));
        assert_eq!(names("orders.2", Name, 0, 10).1, 2, "subjects are searched");
        assert_eq!(names("orders.2 gam", Name, 0, 10).1, 1, "every word");
        assert!(arrange(rows, "", Name, 0, 10).0[0].subscriptions.is_empty());
    }
}
