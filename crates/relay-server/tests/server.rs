//! The server as a browser meets it.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use futures_util::{SinkExt as _, StreamExt as _};
use relay_api::access::{
    AccessSet, AuditEntry, AuditPage, Holder, Language, Preferences, PreferencesGet,
    PreferencesSet, ThemeChoice, UserSave,
};
use relay_api::clusters::{Auth, ClusterAdd, ClusterConfig};
use relay_api::live::{SocketAsk, SocketEvent};
use relay_api::{ApiError, Caller, ClusterId, Listen, LiveEvent, Op, Rights, UserId};
use relay_backend::{Backend, Config};
use relay_server::{Options, Server};
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _};
use tower::ServiceExt as _;

const HOST: &str = "relay.test";
const ORIGIN: &str = "http://relay.test";

async fn server(options: Options) -> (Server, Backend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::open(Config {
        data_dir: dir.path().to_owned(),
        key: Some([1; 32]),
        ldap: None,
    })
    .await
    .unwrap();
    backend
        .ensure_admin(Some("correct horse".into()))
        .await
        .unwrap();
    (Server::new(backend.clone(), options).unwrap(), backend, dir)
}

struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl Answer {
    /// The cookie as a browser would send it back.
    fn cookie(&self) -> String {
        let set = self.headers[header::SET_COOKIE].to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    }
}

async fn send(server: &Server, request: Request<Body>) -> Answer {
    let response = server.router().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 24)
        .await
        .unwrap();
    Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn post(path: &str, cookie: &str, body: impl Into<Body>) -> Request<Body> {
    Request::post(path)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(body.into())
        .unwrap()
}

async fn sign_in(server: &Server, name: &str, password: &str) -> Answer {
    let body = serde_json::json!({ "name": name, "password": password }).to_string();
    send(server, post("/api/sign-in", "", body)).await
}

async fn who_am_i(server: &Server, cookie: &str) -> StatusCode {
    send(server, post("/api/WhoAmI", cookie, "{}")).await.status
}

#[tokio::test]
async fn the_cookie_is_closed_to_scripts_other_sites_and_plain_http() {
    let (server, _, _dir) = server(Options::default()).await;
    let answer = sign_in(&server, "admin", "correct horse").await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let cookie = answer.headers[header::SET_COOKIE].to_str().unwrap();
    for part in [
        "__Host-relay_session=",
        "; HttpOnly",
        "; SameSite=Strict",
        "; Path=/",
        "; Secure",
    ] {
        assert!(cookie.contains(part), "{part} in {cookie}");
    }
    assert!(!cookie.contains("Domain"));
    assert_eq!(who_am_i(&server, &answer.cookie()).await, StatusCode::OK);

    let (insecure, _, _dir) = self::server(Options {
        insecure_cookies: true,
        ..Options::default()
    })
    .await;
    let answer = sign_in(&insecure, "admin", "correct horse").await;
    let cookie = answer.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("relay_session="), "{cookie}");
    assert!(!cookie.contains("Secure"), "{cookie}");
}

#[tokio::test]
async fn only_who_asks_for_it_stays_signed_in() {
    let (server, _, _dir) = server(Options::default()).await;
    for remember in [false, true] {
        let body = serde_json::json!({
            "name": "admin", "password": "correct horse", "remember": remember,
        });
        let answer = send(&server, post("/api/sign-in", "", body.to_string())).await;
        let set = |answer: &Answer| {
            let cookie = answer.headers[header::SET_COOKIE].to_str().unwrap();
            cookie.contains("Max-Age=7776000")
        };
        assert_eq!(set(&answer), remember);
        assert_eq!(who_am_i(&server, &answer.cookie()).await, StatusCode::OK);
        // A new password gives a cookie of the same kind.
        let change = r#"{"current":"correct horse","new":"correct horse"}"#;
        let answer = send(
            &server,
            post("/api/ChangePassword", &answer.cookie(), change),
        )
        .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert_eq!(set(&answer), remember);
        assert_eq!(who_am_i(&server, &answer.cookie()).await, StatusCode::OK);
    }
}

#[tokio::test]
async fn every_address_is_the_sign_in_page_until_there_is_a_session() {
    let (server, _, _dir) = server(Options::default()).await;
    let get = |path: &str, cookie: &str| {
        let request = Request::get(path).header(header::COOKIE, cookie);
        request.body(Body::empty()).unwrap()
    };
    let is_sign_in = |answer: &Answer| answer.body.contains("autocomplete=\"current-password\"");
    for path in ["/", "/index.html", "/c/1/streams/orders.v1"] {
        let page = send(&server, get(path, "")).await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(is_sign_in(&page), "{path}");
        assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    }
    let stale = "__Host-relay_session=nothing";
    assert!(is_sign_in(&send(&server, get("/", stale)).await));
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    let page = send(&server, get("/c/1", &cookie)).await;
    assert!(!is_sign_in(&page));
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");

    let style = send(&server, get("/sign-in/style.css", "")).await;
    let kind = style.headers[header::CONTENT_TYPE].to_str().unwrap();
    assert!(kind.starts_with("text/css"), "{kind}");
    // The page knows the server's words for a wrong password, to translate them.
    let script = send(&server, get("/sign-in/script.js", "")).await;
    let refused = sign_in(&server, "admin", "wrong").await;
    let refused: serde_json::Value = serde_json::from_str(&refused.body).unwrap();
    let words = refused["text"].as_str().unwrap();
    assert!(script.body.contains(&format!("\"{words}\"")), "{words}");
    assert!(script.body.contains("error?.text === ENGLISH.wrong"));
    // What was chosen on it is kept as the console would keep it, one or both.
    for chosen in [r#"{"theme":"dark"}"#, r#"{"language":"pt-BR"}"#] {
        let body = format!(r#"{{"preferences":{chosen}}}"#);
        let answer = send(&server, post("/api/PreferencesSet", &cookie, body)).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
    let kept = send(&server, post("/api/PreferencesGet", &cookie, "{}")).await;
    assert_eq!(kept.body, r#"{"theme":"dark","language":"pt-BR"}"#);
}

#[tokio::test]
async fn without_a_session_nothing_is_answered_and_signing_out_ends_it() {
    let (server, _, _dir) = server(Options::default()).await;
    assert_eq!(who_am_i(&server, "").await, StatusCode::UNAUTHORIZED);
    let made_up = "__Host-relay_session=made-up";
    assert_eq!(who_am_i(&server, made_up).await, StatusCode::UNAUTHORIZED);
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    let out = send(&server, post("/api/sign-out", &cookie, "{}")).await;
    assert!(
        out.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(who_am_i(&server, &cookie).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn other_origins_and_other_content_types_are_refused() {
    let (server, _, _dir) = server(Options::default()).await;
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    let request = |origin: Option<&str>, kind: &str, path: &str| {
        let mut request = Request::post(path)
            .header(header::HOST, HOST)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, kind);
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        request.body(Body::from("{}")).unwrap()
    };
    for path in ["/api/WhoAmI", "/api/sign-in", "/api/sign-out"] {
        for origin in [
            None,
            Some("null"),
            Some("http://evil.test"),
            Some("http://relay.test.evil.test"),
            Some("http://relay.test:81"),
        ] {
            let answer = send(&server, request(origin, "application/json", path)).await;
            assert_eq!(answer.status, StatusCode::FORBIDDEN, "{origin:?} {path}");
        }
        let form = request(Some(ORIGIN), "application/x-www-form-urlencoded", path);
        assert_eq!(
            send(&server, form).await.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }
    let right = request(
        Some(ORIGIN),
        "application/json; charset=utf-8",
        "/api/WhoAmI",
    );
    assert_eq!(send(&server, right).await.status, StatusCode::OK);

    // With a public address only that one counts.
    let (public, _, _dir) = self::server(Options {
        public_url: Some("https://console.example.com:443/".into()),
        ..Options::default()
    })
    .await;
    for (origin, status) in [
        ("https://console.example.com", StatusCode::UNAUTHORIZED),
        ("http://console.example.com", StatusCode::FORBIDDEN),
        (ORIGIN, StatusCode::FORBIDDEN),
    ] {
        let answer = send(
            &public,
            request(Some(origin), "application/json", "/api/WhoAmI"),
        )
        .await;
        assert_eq!(answer.status, status, "{origin}");
    }
}

#[tokio::test]
async fn guessing_a_password_is_slowed_down() {
    let (server, _, _dir) = server(Options::default()).await;
    for _ in 0..10 {
        let answer = sign_in(&server, "admin", "wrong guess").await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
    }
    // Also the right one, or the answer would tell which it is.
    let answer = sign_in(&server, "Admin", "correct horse").await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(answer.headers.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn a_new_password_gives_a_new_session_and_ends_the_others() {
    let (server, _, _dir) = server(Options::default()).await;
    let here = sign_in(&server, "admin", "correct horse").await.cookie();
    let there = sign_in(&server, "admin", "correct horse").await.cookie();
    let body = r#"{"current":"correct horse","new":"battery staple"}"#;
    let answer = send(&server, post("/api/ChangePassword", &here, body)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(who_am_i(&server, &answer.cookie()).await, StatusCode::OK);
    assert_eq!(who_am_i(&server, &here).await, StatusCode::UNAUTHORIZED);
    assert_eq!(who_am_i(&server, &there).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn errors_keep_their_body_and_pages_their_headers() {
    let (server, _, _dir) = server(Options::default()).await;
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    let answer = send(
        &server,
        post("/api/ClusterGet", &cookie, r#"{"cluster":7}"#),
    )
    .await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    let error: ApiError = serde_json::from_str(&answer.body).unwrap();
    assert!(matches!(error, ApiError::NotFound(_)));

    let get = |path: &str| Request::get(path).body(Body::empty()).unwrap();
    let health = send(&server, get("/healthz")).await;
    assert_eq!(health.status, StatusCode::OK);
    let page = send(&server, get("/c/1/streams/orders.v1")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let policy = page.headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(policy.contains("frame-ancestors 'none'"));
    assert!(policy.contains("'wasm-unsafe-eval'"));
    assert!(!policy.contains("'unsafe-inline'"));
    assert_eq!(page.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(page.headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(
        send(&server, get("/api/nothing/here")).await.status,
        StatusCode::NOT_FOUND
    );
    let large = vec![b' '; 9 * 1024 * 1024];
    let answer = send(&server, post("/api/WhoAmI", &cookie, large)).await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
}

async fn ask<O: Op>(backend: &Backend, op: O) -> O::Out {
    let body = serde_json::to_string(&op).unwrap();
    let answer = backend.call(&Caller::Local, O::NAME, &body).await.unwrap();
    serde_json::from_str(&answer).unwrap()
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open(address: &str, cookie: &str, origin: &str) -> Result<Socket, StatusCode> {
    let mut request = format!("ws://{address}/api/live")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert("origin", origin.parse().unwrap());
    headers.insert("cookie", cookie.parse().unwrap());
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status()),
        Err(error) => panic!("{error}"),
    }
}

async fn started(socket: &mut Socket, id: u64) {
    let wait = async {
        loop {
            let message = socket.next().await.expect("the socket is open").unwrap();
            if let Message::Text(text) = message {
                let told: SocketEvent = serde_json::from_str(&text).unwrap();
                assert_eq!(
                    told,
                    SocketEvent {
                        id,
                        event: LiveEvent::Started
                    }
                );
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("it starts")
}

/// The next event that ends a listener.
async fn ending(socket: &mut Socket) -> SocketEvent {
    let wait = async {
        loop {
            let message = socket.next().await.expect("the socket is open").unwrap();
            if let Message::Text(text) = message {
                let told: SocketEvent = serde_json::from_str(&text).unwrap();
                if matches!(told.event, LiveEvent::Ended { .. }) {
                    return told;
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("it ends")
}

#[tokio::test]
async fn a_live_socket_needs_a_session_and_ends_with_the_right_to_see() {
    let options = Options {
        live_check: Some(Duration::from_millis(100)),
        insecure_cookies: true,
        ..Options::default()
    };
    let (server, backend, _dir) = server(options).await;
    // So that only the check of the socket ends a listener.
    backend.hold_listeners();
    // A cluster where nothing answers: listening is allowed all the same.
    let config = ClusterConfig {
        name: "orders".into(),
        urls: vec!["nats://127.0.0.1:1".into()],
        auth: Auth::None,
        ..ClusterConfig::default()
    };
    let cluster: ClusterId = ask(&backend, ClusterAdd { config }).await;
    let ann: UserId = ask(
        &backend,
        UserSave {
            id: None,
            name: "ann".into(),
            password: Some("long enough".into()),
            admin: false,
            can_add_clusters: false,
            disabled: false,
            ldap: false,
        },
    )
    .await
    .id;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let router = server.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let origin = format!("http://{address}");
    let cookie = sign_in(&server, "ann", "long enough").await.cookie();

    assert_eq!(
        open(&address, "relay_session=no", &origin).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        open(&address, &cookie, "http://evil.test").await.err(),
        Some(StatusCode::FORBIDDEN)
    );

    let mut socket = open(&address, &cookie, &origin).await.unwrap();
    let listen = |id| {
        let what = Listen::Rates { cluster };
        Message::text(serde_json::to_string(&SocketAsk::Listen { id, what }).unwrap())
    };
    // Without a grant there is no such cluster.
    socket.send(listen(1)).await.unwrap();
    let told = ending(&mut socket).await;
    assert!(matches!(
        told.event,
        LiveEvent::Ended {
            error: Some(ApiError::NotFound(_))
        }
    ));

    let grant = |rights| AccessSet {
        cluster,
        holder: Holder::User(ann),
        rights,
    };
    ask(&backend, grant(Some(Rights::READ))).await;
    socket.send(listen(2)).await.unwrap();
    started(&mut socket, 2).await;
    // Taking the right away ends what runs.
    ask(&backend, grant(None)).await;
    let told = ending(&mut socket).await;
    assert_eq!(told.id, 2);
    assert!(
        matches!(
            told.event,
            LiveEvent::Ended {
                error: Some(ApiError::Forbidden(_))
            }
        ),
        "{told:?}"
    );

    ask(&backend, grant(Some(Rights::READ))).await;
    socket.send(listen(3)).await.unwrap();
    started(&mut socket, 3).await;
    // And so does the end of the session.
    backend.end_sessions(ann).await.unwrap();
    let told = ending(&mut socket).await;
    assert!(
        matches!(
            told.event,
            LiveEvent::Ended {
                error: Some(ApiError::SignedOut)
            }
        ),
        "{told:?}"
    );
    let wait = async {
        while let Some(Ok(message)) = socket.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("the socket closes");
}

async fn audit(backend: &Backend) -> Vec<AuditEntry> {
    let page = AuditPage {
        before: None,
        limit: 100,
        filter: Default::default(),
    };
    let mut entries = ask(backend, page).await;
    entries.reverse();
    entries
}

#[tokio::test]
async fn signing_in_and_out_is_written_down() {
    let (server, backend, _dir) = server(Options::default()).await;
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    for _ in 0..3 {
        sign_in(&server, " Admin ", "wrong guess").await;
    }
    sign_in(&server, &"x".repeat(500), "wrong guess").await;
    send(&server, post("/api/sign-out", &cookie, "{}")).await;
    // Signing out again, with a session that is over, says nothing new.
    send(&server, post("/api/sign-out", &cookie, "{}")).await;
    let said: Vec<_> = audit(&backend)
        .await
        .into_iter()
        .map(|e| (e.action, e.user, e.target, e.error.is_some()))
        .collect();
    let entry = |action: &str, user: &str, target: &str, failed| {
        (
            action.to_owned(),
            user.to_owned(),
            target.to_owned(),
            failed,
        )
    };
    assert_eq!(
        said,
        [
            entry("FirstAdmin", "server", "admin", false),
            entry("SignIn", "admin", "0.0.0.0", false),
            entry("SignIn", "Admin", "0.0.0.0", true),
            entry("SignIn", &"x".repeat(64), "0.0.0.0", true),
            entry("SignOut", "admin", "", false),
        ]
    );
}

#[tokio::test]
async fn a_made_up_question_is_not_written_down() {
    let (server, backend, _dir) = server(Options::default()).await;
    let cookie = sign_in(&server, "admin", "correct horse").await.cookie();
    let before = audit(&backend).await.len();
    let answer = send(&server, post("/api/DeleteEverything", &cookie, "{}")).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{}", answer.body);
    assert_eq!(audit(&backend).await.len(), before);
}

/// Behind a proxy that is trusted, each client has its own count of guesses, and
/// what a client says about itself does not give it a new one.
#[tokio::test]
async fn guesses_are_counted_by_the_address_the_proxy_saw() {
    let options = Options {
        trusted_proxies: relay_server::networks("10.0.0.1").unwrap(),
        ..Options::default()
    };
    let (server, _, _dir) = server(options).await;
    let guess = |peer: [u8; 4], forwarded: String, password: &str| {
        let body = serde_json::json!({ "name": "admin", "password": password }).to_string();
        let mut request = post("/api/sign-in", "", body);
        request
            .headers_mut()
            .insert("x-forwarded-for", forwarded.parse().unwrap());
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((peer, 4000))));
        send(&server, request)
    };
    let proxy = [10, 0, 0, 1];
    for i in 0..10 {
        // A new made-up address each time, before the one the proxy saw.
        let forwarded = format!("198.51.100.{i}, 203.0.113.7");
        let answer = guess(proxy, forwarded, "wrong guess").await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
    }
    let again = guess(proxy, "198.51.100.99, 203.0.113.7".into(), "correct horse").await;
    assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS);
    // Somebody else behind the same proxy is not held back.
    let other = guess(proxy, "203.0.113.8".into(), "correct horse").await;
    assert_eq!(other.status, StatusCode::OK, "{}", other.body);
    // Without the proxy in between, the header is not believed.
    let stranger = [192, 0, 2, 1];
    for i in 0..10 {
        guess(stranger, format!("203.0.113.{i}"), "wrong guess").await;
    }
    let again = guess(stranger, "203.0.113.200".into(), "correct horse").await;
    assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn each_user_has_preferences_of_their_own() {
    let (server, backend, _dir) = server(Options::default()).await;
    let admin = sign_in(&server, "admin", "correct horse").await.cookie();
    ask(
        &backend,
        UserSave {
            id: None,
            name: "ann".into(),
            password: Some("battery staple".into()),
            admin: false,
            can_add_clusters: false,
            disabled: false,
            ldap: false,
        },
    )
    .await;
    let ann = sign_in(&server, "ann", "battery staple").await.cookie();
    let set = |theme, language| PreferencesSet {
        preferences: Preferences { theme, language },
    };
    let get = async |cookie: &str| -> Preferences {
        let answer = send(&server, post("/api/PreferencesGet", cookie, "{}")).await;
        serde_json::from_str(&answer.body).unwrap()
    };
    let save = async |cookie: &str, op: PreferencesSet| {
        let body = serde_json::to_string(&op).unwrap();
        let answer = send(&server, post("/api/PreferencesSet", cookie, body)).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    };
    assert_eq!(get(&ann).await, Preferences::default());
    save(&ann, set(Some(ThemeChoice::Dark), None)).await;
    save(&ann, set(None, Some(Language::Portuguese))).await;
    let chosen = get(&ann).await;
    assert_eq!(chosen.theme, Some(ThemeChoice::Dark));
    assert_eq!(chosen.language, Some(Language::Portuguese));
    assert_eq!(get(&admin).await, Preferences::default());
    // The desktop's are apart from all users', and are one.
    for theme in [ThemeChoice::Light, ThemeChoice::System] {
        ask(&backend, set(Some(theme), None)).await;
    }
    let local = ask(&backend, PreferencesGet {}).await;
    assert_eq!(local.theme, Some(ThemeChoice::System));
    assert_eq!(get(&ann).await, chosen);
}
