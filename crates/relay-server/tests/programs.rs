//! The server as a program with an access token meets it.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use relay_api::access::{TOKEN_QUESTIONS, TokenCreate};
use relay_api::clusters::{ClusterAdd, ClusterConfig};
use relay_api::{Caller, ClusterId, Needs, Op, Rights, UserId};
use relay_backend::{Backend, Config};
use relay_server::{Options, Server};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const VERSION: &str = "2026-07-28";

struct Relay {
    server: Server,
    backend: Backend,
    cluster: ClusterId,
    admin: Caller,
    _dir: tempfile::TempDir,
}

async fn relay() -> Relay {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    let password = Some("correct horse".into());
    backend.ensure_admin(password).await.unwrap();
    let config = ClusterConfig {
        name: "orders".into(),
        // Nothing listens there.
        urls: vec!["nats://127.0.0.1:1".into()],
        ..ClusterConfig::default()
    };
    let cluster = ask(&backend, &Caller::Local, ClusterAdd { config }).await;
    Relay {
        server: Server::new(backend.clone(), Options::default()).unwrap(),
        backend,
        cluster,
        admin: Caller::User(UserId(1)),
        _dir: dir,
    }
}

async fn ask<O: Op>(backend: &Backend, who: &Caller, op: O) -> O::Out {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(who, O::NAME, &body).await.unwrap();
    serde_json::from_str(&answer).unwrap()
}

impl Relay {
    async fn token(&self, rights: Rights) -> String {
        let op = TokenCreate {
            name: "script".into(),
            days: 7,
            access: vec![(self.cluster, rights)],
        };
        format!("Bearer {}", ask(&self.backend, &self.admin, op).await)
    }

    async fn send(&self, path: &str, headers: &[(&str, &str)], body: &str) -> (StatusCode, Value) {
        let mut request = Request::post(path)
            .header(header::HOST, "relay.test")
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_owned())).unwrap();
        let response = self.server.router().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 24)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// A request of the newest version, with its headers.
    async fn mcp(&self, token: &str, method: &str, mut params: Value) -> (StatusCode, Value) {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": VERSION,
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let name = params["name"].as_str().unwrap_or_default().to_owned();
        let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        let mut headers = vec![
            ("authorization", token),
            ("mcp-protocol-version", VERSION),
            ("mcp-method", method),
        ];
        if !name.is_empty() {
            headers.push(("mcp-name", &name));
        }
        self.send("/mcp", &headers, &body.to_string()).await
    }

    async fn older(&self, token: &str, version: &str, body: Value) -> (StatusCode, Value) {
        let headers = [("authorization", token), ("mcp-protocol-version", version)];
        self.send("/mcp", &headers, &body.to_string()).await
    }
}

#[tokio::test]
async fn a_token_needs_no_origin_but_a_wrong_one_is_refused() {
    let relay = relay().await;
    let token = relay.token(Rights::LOOK).await;
    let path = "/api/ClusterList";
    let good = ("authorization", token.as_str());
    let (status, answer) = relay.send(path, &[good], "{}").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer[0]["rights"], json!(["view"]));

    let own = ("origin", "http://relay.test");
    let other = ("origin", "http://evil.test");
    assert_eq!(relay.send(path, &[good, own], "{}").await.0, 200);
    assert_eq!(relay.send(path, &[good, other], "{}").await.0, 403);
    assert_eq!(relay.send("/mcp", &[good, other], "{}").await.0, 403);
    // Without a token everything is as it was, and signing in is never for programs.
    assert_eq!(relay.send(path, &[], "{}").await.0, 403);
    assert_eq!(relay.send("/api/sign-in", &[good], "{}").await.0, 403);
    assert_eq!(relay.send("/api/sign-out", &[good], "{}").await.0, 403);

    let basic = ("authorization", "Basic abc");
    assert_eq!(relay.send("/mcp", &[basic], "{}").await.0, 401);
    for wrong in ["Bearer relay_no", "Bearer other"] {
        let wrong = ("authorization", wrong);
        assert_eq!(relay.send(path, &[wrong], "{}").await.0, 401);
        assert_eq!(relay.send("/mcp", &[wrong], "{}").await.0, 401);
    }
}

#[tokio::test]
async fn a_cookie_does_not_count_where_a_token_does() {
    let relay = relay().await;
    let session = relay.backend.new_session(UserId(1)).await.unwrap();
    let cookie = format!("__Host-relay_session={session}");
    let cookie = ("cookie", cookie.as_str());
    let origin = ("origin", "http://relay.test");
    let path = "/api/UserList";
    assert_eq!(relay.send(path, &[cookie, origin], "{}").await.0, 200);
    // The sign-in of a proxy in front of Relay is not meant for it.
    for proxy in ["Basic abc", "Bearer eyJ.proxy"] {
        let proxy = ("authorization", proxy);
        let from_page = [cookie, origin, proxy];
        assert_eq!(relay.send(path, &from_page, "{}").await.0, 200);
        assert_eq!(relay.send(path, &[cookie, proxy], "{}").await.0, 403);
    }
    let wrong = ("authorization", "Bearer relay_no");
    assert_eq!(
        relay.send(path, &[cookie, origin, wrong], "{}").await.0,
        401
    );
    let token = relay.token(Rights::LOOK).await;
    let token = ("authorization", token.as_str());
    assert_eq!(
        relay.send(path, &[cookie, origin, token], "{}").await.0,
        403
    );
    assert_eq!(relay.send("/mcp", &[cookie, origin], "{}").await.0, 401);
}

#[tokio::test]
async fn a_token_that_asks_too_much_has_to_wait() {
    let relay = relay().await;
    let (busy, calm) = (
        relay.token(Rights::LOOK).await,
        relay.token(Rights::LOOK).await,
    );
    let ask = async |token: &str| {
        let token = ("authorization", token);
        relay.send("/api/ClusterList", &[token], "{}").await.0
    };
    for _ in 0..600 {
        assert_eq!(ask(&busy).await, 200);
    }
    assert_eq!(ask(&busy).await, 429);
    assert_eq!(ask(&calm).await, 200);
}

#[tokio::test]
async fn the_newest_protocol_needs_no_handshake() {
    let relay = relay().await;
    let token = relay.token(Rights::READ).await;
    let (status, answer) = relay.mcp(&token, "server/discover", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let result = &answer["result"];
    assert_eq!(answer["id"], 7);
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"][0], VERSION);
    assert_eq!(result["cacheScope"], "private");
    assert!(result["ttlMs"].is_u64());

    let (_, answer) = relay.mcp(&token, "tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 10);
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );

    let look = relay.token(Rights::LOOK).await;
    let (_, answer) = relay.mcp(&look, "tools/list", json!({})).await;
    let text = answer["result"]["tools"].to_string();
    assert!(text.contains("list_clusters") && !text.contains("read_message"));

    let call = json!({ "name": "list_clusters", "arguments": {} });
    let (_, answer) = relay.mcp(&token, "tools/call", call).await;
    let result = &answer["result"];
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(r#""name":"orders""#), "{text}");

    // What a tool cannot do is for the program to read; what is no tool is its fault.
    let call = json!({ "name": "streams", "arguments": { "cluster": "order" } });
    let (status, answer) = relay.mcp(&token, "tools/call", call).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["result"]["isError"], true);
    let text = &answer["result"]["content"][0]["text"];
    assert_eq!(text, "There is no cluster order. Did you mean orders?");
    let call = json!({ "name": "delete_stream" });
    let (status, answer) = relay.mcp(&token, "tools/call", call).await;
    assert_eq!(
        (status.as_u16(), &answer["error"]["code"]),
        (400, &json!(-32602))
    );
    let (status, answer) = relay.mcp(&token, "resources/list", json!({})).await;
    assert_eq!(
        (status.as_u16(), &answer["error"]["code"]),
        (404, &json!(-32601))
    );
}

#[tokio::test]
async fn headers_and_body_must_say_the_same() {
    let relay = relay().await;
    let token = relay.token(Rights::LOOK).await;
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": VERSION,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let list = |meta: &Value| {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta } })
            .to_string()
    };
    let auth = ("authorization", token.as_str());
    let version = ("mcp-protocol-version", VERSION);
    let code = async |headers: &[(&str, &str)], body: &str| {
        let (status, answer) = relay.send("/mcp", headers, body).await;
        (status.as_u16(), answer["error"]["code"].clone())
    };
    let good = [auth, version, ("mcp-method", "tools/list")];
    assert_eq!(code(&good, &list(&meta)).await, (200, Value::Null));
    let other = [auth, version, ("mcp-method", "tools/call")];
    assert_eq!(code(&other, &list(&meta)).await, (400, json!(-32020)));
    let without = [auth, version];
    assert_eq!(code(&without, &list(&meta)).await, (400, json!(-32020)));
    assert_eq!(code(&good, &list(&json!({}))).await, (400, json!(-32602)));
    let mut future = meta.clone();
    future["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    let (status, answer) = relay.send("/mcp", &good, &list(&future)).await;
    assert_eq!(
        (status.as_u16(), &answer["error"]["code"]),
        (400, &json!(-32022))
    );
    assert_eq!(answer["error"]["data"]["requested"], "2099-01-01");
    assert_eq!(code(&good, "nonsense").await, (400, json!(-32700)));
    assert_eq!(code(&good, "[]").await, (400, json!(-32600)));
}

#[tokio::test]
async fn older_programs_begin_with_a_handshake() {
    let relay = relay().await;
    let token = relay.token(Rights::LOOK).await;
    for (asked, given) in [
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2024-11-05", "2025-11-25"),
    ] {
        let hello = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": asked, "capabilities": {}, "clientInfo": { "name": "x", "version": "1" },
        }});
        let headers = [("authorization", token.as_str())];
        let (status, answer) = relay.send("/mcp", &headers, &hello.to_string()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answer["result"]["protocolVersion"], given);
        assert_eq!(answer["result"]["serverInfo"]["name"], "relay");
    }
    let version = "2025-11-25";
    let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let (status, _) = relay.older(&token, version, ready).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let (_, answer) = relay.older(&token, version, list).await;
    assert_eq!(answer["result"]["tools"].as_array().unwrap().len(), 7);
    assert!(answer["result"].get("resultType").is_none());
    let ping = json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" });
    let (_, answer) = relay.older(&token, version, ping).await;
    assert_eq!(answer["result"], json!({}));

    let get = Request::get("/mcp").body(Body::empty()).unwrap();
    let response = relay.server.router().oneshot(get).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

/// `site/api.json` is what the website shows. When this fails, a question or an answer
/// changed, and with it what programs of others rely on: is that wanted?
#[test]
fn the_documented_questions_and_answers_are_the_real_ones() {
    fn check<O: Op>(example: &Value) {
        let name = O::NAME;
        let question: O = serde_json::from_value(example["question"].clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            serde_json::to_value(question).unwrap(),
            example["question"],
            "{name}"
        );
        let answer: O::Out = serde_json::from_value(example["answer"].clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            example["answer"],
            "{name}"
        );
        let right = match O::NEEDS {
            Needs::On(right) => right.name(),
            _ => "any",
        };
        assert_eq!(right, example["right"], "{name}");
    }
    use relay_api::{clusters::*, jetstream::*, kv::*, messages::*, monitor::*};
    let examples = include_str!("../../../site/api.json");
    let examples: Vec<Value> = serde_json::from_str(examples).unwrap();
    let names: Vec<_> = examples.iter().filter_map(|e| e["name"].as_str()).collect();
    assert_eq!(names, TOKEN_QUESTIONS);
    macro_rules! check_all {
        ($($name:ident)*) => {
            for example in &examples {
                match example["name"].as_str().unwrap() {
                    $(stringify!($name) => check::<$name>(example),)*
                    other => panic!("{other} is not looked at here"),
                }
            }
        };
    }
    check_all!(
        ClusterList OverviewGet RateHistory ServerList EventPage ConnectionList ReachOf
        StreamList StreamGet ConsumerList ConsumerGet MessageList MessageGet BucketList
        KeyList KeyHistory Publish Request KeyPut KeyDelete
    );
}
