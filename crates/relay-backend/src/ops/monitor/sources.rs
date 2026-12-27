//! Where server figures come from, best first: the system account, then the HTTP
//! monitoring addresses. Both give the same JSON.

use super::parse;
use crate::hub::Nats;
use crate::{Result, hub::PATIENCE};
use async_nats::Client;
use futures_util::{StreamExt, future::join_all};
use relay_api::ApiError;
use relay_api::Code;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

/// What to say where neither source is set up.
pub(crate) const CONFIGURE: &str = "Server figures need the system account or the \
     monitoring address. Set one in the cluster's settings.";

/// How long no further server may answer before the gathering ends.
const SILENCE: Duration = Duration::from_millis(300);
/// The longest one gathering takes, and how many answers it keeps.
const GATHER: Duration = Duration::from_secs(3);
const ANSWERS: usize = 256;
/// The largest answer of a monitoring address that is read.
const BODY: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Endpoint {
    Varz,
    Connz,
    Jsz,
    Subsz,
}

impl Endpoint {
    fn subject(self) -> &'static str {
        match self {
            Self::Varz => "VARZ",
            Self::Connz => "CONNZ",
            Self::Jsz => "JSZ",
            Self::Subsz => "SUBSZ",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Varz => "varz",
            Self::Connz => "connz",
            Self::Jsz => "jsz",
            Self::Subsz => "subsz",
        }
    }
}

/// The options of `/connz` and `/subsz`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ask {
    pub sort: Option<&'static str>,
    /// Account and user of each connection.
    pub auth: bool,
    /// The subjects each connection subscribes to, and with `detail` their figures.
    pub subjects: bool,
    pub detail: bool,
    pub closed: bool,
    /// Open and closed ones.
    pub any_state: bool,
    pub offset: u64,
    pub limit: u32,
    pub cid: Option<u64>,
    /// Only the connections of this account.
    pub account: Option<String>,
    /// Only subscriptions that a message on this subject would reach.
    pub test: Option<String>,
}

impl Ask {
    fn state(&self) -> (u8, &'static str) {
        match (self.any_state, self.closed) {
            (true, _) => (2, "any"),
            (false, true) => (1, "closed"),
            (false, false) => (0, "open"),
        }
    }

    /// As the system account takes them.
    fn json(&self, what: Endpoint) -> Value {
        let mut all = Map::new();
        match what {
            Endpoint::Connz => {
                all.insert("auth".into(), self.auth.into());
                all.insert("subscriptions".into(), self.subjects.into());
                all.insert("subscriptions_detail".into(), self.detail.into());
                all.insert("state".into(), self.state().0.into());
                if let Some(account) = &self.account {
                    all.insert("acc".into(), account.clone().into());
                }
            }
            Endpoint::Subsz => {
                all.insert("subscriptions".into(), true.into());
                if let Some(test) = &self.test {
                    all.insert("test".into(), test.clone().into());
                }
            }
            Endpoint::Varz | Endpoint::Jsz => return json!({}),
        }
        all.insert("offset".into(), self.offset.into());
        all.insert("limit".into(), self.limit.into());
        if let Some(sort) = self.sort {
            all.insert("sort".into(), sort.into());
        }
        if let Some(cid) = self.cid {
            all.insert("cid".into(), cid.into());
        }
        Value::Object(all)
    }

    /// As a monitoring address takes them.
    fn query(&self, what: Endpoint) -> Vec<(&'static str, String)> {
        let mut all = Vec::new();
        match what {
            Endpoint::Connz => {
                all.push(("auth", self.auth.to_string()));
                if self.detail {
                    all.push(("subs", "detail".into()));
                } else if self.subjects {
                    all.push(("subs", "1".into()));
                }
                all.push(("state", self.state().1.into()));
                if let Some(account) = &self.account {
                    all.push(("acc", account.clone()));
                }
            }
            Endpoint::Subsz => {
                all.push(("subs", "1".into()));
                if let Some(test) = &self.test {
                    all.push(("test", test.clone()));
                }
            }
            Endpoint::Varz | Endpoint::Jsz => return all,
        }
        all.push(("offset", self.offset.to_string()));
        all.push(("limit", self.limit.to_string()));
        if let Some(sort) = self.sort {
            all.push(("sort", sort.into()));
        }
        if let Some(cid) = self.cid {
            all.push(("cid", cid.to_string()));
        }
        all
    }
}

#[derive(Debug, Default)]
pub(crate) struct Answers {
    /// The id of each server, its name where the answer says it, and what it said.
    pub values: Vec<(String, String, Value)>,
    /// Who did not answer, or answered with an error.
    pub missing: Vec<(String, String)>,
}

/// The id of a server goes into a subject, so it may hold nothing else.
pub(crate) fn check_id(id: &str) -> Result<()> {
    if !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err(ApiError::NotFound(Code::NoServer.say()))
    }
}

/// Asks every server, or the one with the id `server`. `expect` is how many
/// answers are likely, to stop waiting early.
pub(crate) async fn ask(
    nats: &Nats,
    what: Endpoint,
    options: &Ask,
    server: Option<&str>,
    expect: usize,
) -> Result<Answers> {
    if let Some(id) = server {
        check_id(id)?;
    }
    let mut why = String::new();
    if let Some(system) = &nats.system {
        let answers = system_ask(system, what, options, server, expect).await?;
        if !answers.values.is_empty() {
            return Ok(answers);
        }
        why = match answers.missing.first() {
            Some((_, error)) => format!("The system account got: {error}"),
            None => "No server answered the system account. Check that the account set \
                     for it is the system account."
                .into(),
        };
    }
    if !nats.config.monitoring.is_empty() {
        let mut answers = http_ask(nats, what, options).await;
        if let Some(id) = server {
            answers.values.retain(|(found, ..)| found == id);
        }
        if answers.values.is_empty()
            && let Some((address, error)) = answers.missing.first()
        {
            return Err(ApiError::Unavailable(format!(
                "The monitoring address {address} did not answer: {error}"
            )));
        }
        return Ok(answers);
    }
    Err(ApiError::Unavailable(if why.is_empty() {
        CONFIGURE.into()
    } else {
        why
    }))
}

async fn system_ask(
    system: &Client,
    what: Endpoint,
    options: &Ask,
    server: Option<&str>,
    expect: usize,
) -> Result<Answers> {
    let subject = format!(
        "$SYS.REQ.SERVER.{}.{}",
        server.unwrap_or("PING"),
        what.subject()
    );
    let expect = if server.is_some() { 1 } else { expect };
    let mut answers = Answers::default();
    for value in gather(system, subject, &options.json(what), expect).await? {
        let server = value.get("server").cloned().unwrap_or_default();
        let (id, name) = (parse::text(&server, "id"), parse::text(&server, "name"));
        if let Some(error) = value.get("error") {
            let text = parse::text(error, "description");
            answers.missing.push((name, text));
        } else if let Some(data) = value.get("data") {
            answers.values.push((id, name, data.clone()));
        }
    }
    Ok(answers)
}

/// Publishes one request and takes every answer until it is quiet.
async fn gather(
    client: &Client,
    subject: String,
    body: &Value,
    expect: usize,
) -> Result<Vec<Value>> {
    let failed = |error: String| ApiError::Nats(error);
    let inbox = client.new_inbox();
    let mut replies = client
        .subscribe(inbox.clone())
        .await
        .map_err(|e| failed(e.to_string()))?;
    client
        .publish_with_reply(subject, inbox, body.to_string().into())
        .await
        .map_err(|e| failed(e.to_string()))?;
    let end = Instant::now() + GATHER;
    let mut wait = end;
    let mut all = Vec::new();
    while all.len() < ANSWERS {
        let Ok(Some(message)) = timeout_at(wait, replies.next()).await else {
            break;
        };
        // A status without a body says that nobody listens.
        if message.payload.is_empty() {
            break;
        }
        if let Ok(value) = serde_json::from_slice(&message.payload) {
            all.push(value);
        }
        let silence = if expect > 0 && all.len() >= expect {
            SILENCE / 3
        } else {
            SILENCE
        };
        wait = end.min(Instant::now() + silence);
    }
    Ok(all)
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| builder().build().expect("a client of HTTP"))
}

fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PATIENCE)
        .connect_timeout(Duration::from_secs(2))
}

async fn get(
    client: &reqwest::Client,
    url: String,
    query: &[(&str, String)],
) -> Result<Value, String> {
    // The address is left out of errors: it may hold a password.
    let say = |error: reqwest::Error| {
        let text = if error.is_timeout() {
            "no answer in time"
        } else if error.is_connect() {
            "cannot connect"
        } else {
            "the request failed"
        };
        text.to_owned()
    };
    let mut response = client.get(url).query(query).send().await.map_err(say)?;
    if !response.status().is_success() {
        return Err(format!("it answered {}", response.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(say)? {
        if body.len() + chunk.len() > BODY {
            return Err("its answer is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "it did not answer with JSON".into())
}

/// An address without its user and password, to name it on screen.
fn shown(address: &str) -> String {
    let mut value = Value::from(address);
    parse::scrub(&mut value);
    value.as_str().unwrap_or_default().to_owned()
}

async fn http_ask(nats: &Nats, what: Endpoint, options: &Ask) -> Answers {
    let own;
    let client = match &nats.config.tls_ca {
        Some(pem) => {
            let certificates = reqwest::Certificate::from_pem_bundle(pem.as_bytes());
            let mut builder = builder();
            for certificate in certificates.unwrap_or_default() {
                builder = builder.add_root_certificate(certificate);
            }
            match builder.build() {
                Ok(client) => {
                    own = client;
                    &own
                }
                Err(_) => client(),
            }
        }
        None => client(),
    };
    let query = options.query(what);
    let requests = nats.config.monitoring.iter().map(|address| {
        let base = address.trim().trim_end_matches('/');
        let url = format!("{base}/{}", what.path());
        let query = &query;
        async move { (shown(base), get(client, url, query).await) }
    });
    let mut answers = Answers::default();
    for (address, result) in join_all(requests).await {
        match result {
            Ok(value) => {
                let id = parse::text(&value, "server_id");
                let name = parse::text(&value, "server_name");
                // Two addresses of one server count once.
                if !answers.values.iter().any(|(known, ..)| *known == id) {
                    answers.values.push((id, name, value));
                }
            }
            Err(error) => answers.missing.push((address, error)),
        }
    }
    answers
}
