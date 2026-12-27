//! Asking the JetStream API, and what it says back.

use crate::hub::Nats;
use crate::{Backend, Result};
use async_nats::RequestErrorKind;
use bytes::Bytes;
use relay_api::{ApiError, ClusterId, Time};
use serde_json::Value;
use std::sync::Arc;

/// Lists ask for this many at most.
pub(super) const MOST_LISTED: usize = 10_000;

/// Where the JetStream of this cluster listens.
pub(super) fn prefix(nats: &Nats) -> String {
    match &nats.config.js_domain {
        Some(domain) => format!("$JS.{domain}.API"),
        None => "$JS.API".into(),
    }
}

pub(super) fn lost(error: async_nats::RequestError) -> ApiError {
    match error.kind() {
        RequestErrorKind::TimedOut => ApiError::Timeout("NATS did not answer in time.".into()),
        RequestErrorKind::NoResponders => ApiError::Unavailable(
            "JetStream does not answer here. It is not enabled for this account.".into(),
        ),
        _ => ApiError::Nats(error.to_string()),
    }
}

/// NATS's own words, with its codes.
pub(super) fn said(error: &Value) -> ApiError {
    let code = error["code"].as_u64().unwrap_or(0);
    let number = error["err_code"].as_u64().unwrap_or(0);
    let words = error["description"].as_str().unwrap_or("unknown error");
    let text = format!("{words} (code {code}, error {number})");
    match code {
        404 => ApiError::NotFound(text),
        503 => ApiError::Unavailable(text),
        _ => ApiError::Nats(text),
    }
}

/// The answer as it was sent.
pub(super) async fn raw(nats: &Nats, subject: &str, body: &Value) -> Result<Bytes> {
    let subject = format!("{}.{subject}", prefix(nats));
    let body = Bytes::from(body.to_string());
    let message = nats.client.request(subject, body).await.map_err(lost)?;
    Ok(message.payload)
}

/// The answer, unless it is an error.
pub(super) fn read(bytes: &[u8]) -> Result<Value> {
    let answer: Value = serde_json::from_slice(bytes)
        .map_err(|error| ApiError::Internal(format!("JetStream answered oddly: {error}")))?;
    match answer.get("error") {
        Some(error) => Err(said(error)),
        None => Ok(answer),
    }
}

pub(super) async fn ask(nats: &Nats, subject: &str, body: &Value) -> Result<Value> {
    read(&raw(nats, subject, body).await?)
}

/// The entries of a paged list, at most [`MOST_LISTED`], and whether there are
/// more.
pub(super) async fn pages(nats: &Nats, subject: &str, field: &str) -> Result<(Vec<Value>, bool)> {
    let mut all = Vec::new();
    let mut more;
    loop {
        let mut answer = ask(nats, subject, &serde_json::json!({ "offset": all.len() })).await?;
        let total = answer["total"].as_u64().unwrap_or(0) as usize;
        let page = match answer.get_mut(field).map(Value::take) {
            Some(Value::Array(page)) => page,
            _ => Vec::new(),
        };
        more = total > MOST_LISTED;
        if page.is_empty() {
            break;
        }
        all.extend(page);
        if all.len() >= total || all.len() >= MOST_LISTED {
            break;
        }
    }
    more |= all.len() > MOST_LISTED;
    all.truncate(MOST_LISTED);
    Ok((all, more))
}

/// `None` for what is not there, and for the zero time of NATS.
pub(super) fn time(value: &Value) -> Option<Time> {
    let at: jiff::Timestamp = value.as_str()?.parse().ok()?;
    let ms = at.as_millisecond();
    (ms > 0).then_some(Time(ms))
}

pub(super) fn rfc3339(time: Time) -> Result<String> {
    jiff::Timestamp::from_millisecond(time.0)
        .map(|at| at.to_string())
        .map_err(|_| ApiError::Invalid("This is not a time.".into()))
}

/// A name of a stream or a consumer, fit to be a token of a subject.
pub(super) fn name<'a>(what: &str, name: &'a str) -> Result<&'a str> {
    let bad = |c: char| c.is_whitespace() || c.is_control() || ".*>/\\".contains(c);
    if name.is_empty() || name.len() > 255 || name.chars().any(bad) {
        return Err(ApiError::Invalid(format!(
            "A {what} name has no spaces, dots, wildcards or slashes, and is not empty."
        )));
    }
    Ok(name)
}

/// A subject, with wildcards.
pub(super) fn subject(subject: &str) -> Result<&str> {
    let tokens: Vec<&str> = subject.split('.').collect();
    let last = tokens.len() - 1;
    let fine = tokens.iter().enumerate().all(|(i, token)| {
        !token.is_empty()
            && !token.chars().any(|c| c.is_whitespace() || c.is_control())
            && (*token != ">" || i == last)
    });
    if !fine {
        return Err(ApiError::Invalid(format!(
            "\u{201c}{subject}\u{201d} is not a subject: no spaces or empty parts, and > only at the end."
        )));
    }
    Ok(subject)
}

/// Whether the server of this connection is at least `major.minor`.
pub(super) fn at_least(version: &str, major: u32, minor: u32) -> bool {
    let mut parts = version
        .split(['.', '-'])
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let have = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    have >= (major, minor)
}

impl Backend {
    pub(super) async fn js(&self, cluster: ClusterId) -> Result<Arc<Nats>> {
        self.nats(cluster).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_subjects_are_checked_before_they_are_sent() {
        assert!(name("stream", "orders_v2").is_ok());
        for bad in ["", "a.b", "a b", "a*", ">", "a/b"] {
            assert!(name("stream", bad).is_err(), "{bad}");
        }
        for good in ["a", "a.*.b", "a.>", "a.b*"] {
            assert!(subject(good).is_ok(), "{good}");
        }
        for bad in ["", "a..b", ".a", "a.", "a.>.b", "a b"] {
            assert!(subject(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors_keep_the_words_and_codes_of_nats() {
        let error =
            serde_json::json!({"code": 404, "err_code": 10059, "description": "stream not found"});
        assert_eq!(
            said(&error),
            ApiError::NotFound("stream not found (code 404, error 10059)".into())
        );
    }

    #[test]
    fn versions_and_times() {
        assert!(at_least("2.11.0", 2, 11));
        assert!(at_least("2.12.1-beta", 2, 11));
        assert!(!at_least("2.10.20", 2, 11));
        assert!(!at_least("", 2, 11));
        assert_eq!(time(&"0001-01-01T00:00:00Z".into()), None);
        let at = time(&"2026-01-02T03:04:05.123456789Z".into()).unwrap();
        assert_eq!(rfc3339(at).unwrap(), "2026-01-02T03:04:05.123Z");
    }
}
