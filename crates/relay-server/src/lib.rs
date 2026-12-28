//! Relay over HTTP. The backend decides who may do what; this says who asks, and
//! keeps other sites of the browser out.

mod assets;
mod ldap;
mod limit;
mod live;
mod mcp;
mod proxy;
mod token;

pub use ldap::Ldap;
pub use proxy::{Network, networks};

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use limit::Limiter;
use relay_api::Code;
use relay_api::{ApiError, Caller, Op as _};
use relay_backend::Backend;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, watch};

/// The largest question: a message to publish or a set of schemas.
const BODY: usize = 8 * 1024 * 1024;
/// Ends the cookie of somebody who wants to stay signed in, so that a new password
/// can give them a cookie of the same kind. It is no character of a token.
const REMEMBER: &str = ".keep";
/// Nobody is signed in yet, so a sign-in is kept small.
const SIGN_IN_BODY: usize = 8 * 1024;
/// How long a body may take to arrive.
const SLOW: Duration = Duration::from_secs(30);
/// Sign-ins that are checked or wait to be.
const SIGNING_IN: usize = 32;
/// Live sockets of one user, and of all.
const SOCKETS_EACH: usize = 16;
const SOCKETS: usize = 1024;

/// What the server is told at its start, besides where to listen.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The address people type, such as `https://relay.example.com`. Without it the
    /// `Origin` of a request must name the host that was asked.
    pub public_url: Option<String>,
    /// The cookie also goes over plain HTTP.
    pub insecure_cookies: bool,
    /// How often a live socket is checked, for tests.
    pub live_check: Option<Duration>,
    /// Proxies that are believed about the address of their caller.
    pub trusted_proxies: Vec<Network>,
}

#[derive(Clone)]
pub struct Server {
    backend: Backend,
    options: Arc<Options>,
    attempts: Arc<Limiter>,
    signing_in: Arc<Semaphore>,
    sockets: Arc<Mutex<HashMap<i64, usize>>>,
    programs: Arc<token::Programs>,
    stop: watch::Sender<bool>,
}

impl Server {
    pub fn new(backend: Backend, mut options: Options) -> Result<Self, String> {
        if let Some(url) = &options.public_url {
            let origin = origin_of(url).ok_or_else(|| {
                format!("{url} is not an address such as https://relay.example.com")
            })?;
            options.public_url = Some(origin);
        }
        Ok(Self {
            backend,
            options: Arc::new(options),
            attempts: Arc::default(),
            signing_in: Arc::new(Semaphore::new(SIGNING_IN)),
            sockets: Arc::default(),
            programs: Arc::default(),
            stop: watch::channel(false).0,
        })
    }

    /// Closes the live sockets, which would otherwise hold the server open.
    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .route(
                "/api/sign-in",
                post(sign_in).layer(DefaultBodyLimit::max(SIGN_IN_BODY)),
            )
            .route("/api/sign-out", post(sign_out))
            .route("/api/live", get(listen))
            .route("/api/{name}", post(call))
            .route("/mcp", post(mcp::post).fallback(mcp::other))
            .fallback(page)
            .layer(middleware::from_fn_with_state(self.clone(), guard))
            .with_state(self.clone())
    }
}

/// `scheme://host[:port]`, without the port that goes without saying.
fn origin_of(url: &str) -> Option<String> {
    let url: Uri = url.trim().parse().ok()?;
    let scheme = url.scheme_str()?.to_ascii_lowercase();
    let usual = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => return None,
    };
    let authority = url.authority()?.as_str().to_ascii_lowercase();
    if authority.contains('@') {
        return None;
    }
    let authority = authority.strip_suffix(usual).unwrap_or(&authority);
    Some(format!("{scheme}://{authority}"))
}

/// Whether the request comes from a page of this server. A browser says where
/// from on every POST and WebSocket; who does not say is refused.
fn same_origin(options: &Options, headers: &HeaderMap) -> bool {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let Some(origin) = text(header::ORIGIN).and_then(origin_of) else {
        return false;
    };
    match &options.public_url {
        Some(public) => origin == *public,
        None => {
            let Some(host) = text(header::HOST) else {
                return false;
            };
            let scheme = origin
                .split_once("://")
                .map_or("http", |(scheme, _)| scheme);
            origin_of(&format!("{scheme}://{host}")).is_some_and(|asked| asked == origin)
        }
    }
}

fn status_of(error: &ApiError) -> StatusCode {
    match error {
        ApiError::SignedOut => StatusCode::UNAUTHORIZED,
        ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
        ApiError::NotFound(_) => StatusCode::NOT_FOUND,
        ApiError::Invalid(_) => StatusCode::BAD_REQUEST,
        ApiError::Conflict(_) => StatusCode::CONFLICT,
        ApiError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        ApiError::NoResponders => StatusCode::SERVICE_UNAVAILABLE,
        ApiError::Offline(_) | ApiError::Nats(_) => StatusCode::BAD_GATEWAY,
        ApiError::Unavailable(_) => StatusCode::NOT_IMPLEMENTED,
        ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn json(status: StatusCode, body: String) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (status, headers, body).into_response()
}

fn refusal(status: StatusCode, error: &ApiError) -> Response {
    let body = serde_json::to_string(error).unwrap_or_else(|_| "null".into());
    json(status, body)
}

fn failed(error: ApiError) -> Response {
    refusal(status_of(&error), &error)
}

/// Before every request: state changes and sockets only from this server's own
/// pages and as JSON; after it, the headers that keep the page to itself. A program with
/// a token is no page and names no origin. No page of another site can send one without
/// asking first, which nobody here answers.
async fn guard(State(server): State<Server>, request: Request, next: Next) -> Response {
    let changes = !matches!(*request.method(), Method::GET | Method::HEAD);
    let socket = request.uri().path() == "/api/live";
    let program = token::is_for_programs(request.uri().path(), request.headers())
        && !request.headers().contains_key(header::ORIGIN);
    let mut response =
        if (changes || socket) && !program && !same_origin(&server.options, request.headers()) {
            failed(ApiError::Forbidden(
                "This request does not come from the pages of this server.".into(),
            ))
        } else if changes && !is_json(request.headers()) {
            refusal(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                &ApiError::Invalid("Send application/json.".into()),
            )
        } else {
            next.run(request).await
        };
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
             style-src 'self'; connect-src 'self'; img-src 'self' data: blob:; \
             font-src 'self' data:; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
}

impl Server {
    /// With `__Host-` a browser takes the cookie only from this host over HTTPS.
    fn cookie_name(&self) -> &'static str {
        if self.options.insecure_cookies {
            "relay_session"
        } else {
            "__Host-relay_session"
        }
    }

    /// Without `seconds` the browser forgets it when it is closed.
    fn cookie(&self, token: &str, seconds: Option<u64>) -> HeaderValue {
        let age = seconds.map_or_else(String::new, |s| format!("; Max-Age={s}"));
        let secure = if self.options.insecure_cookies {
            ""
        } else {
            "; Secure"
        };
        let name = self.cookie_name();
        let text = format!("{name}={token}; Path=/; HttpOnly; SameSite=Strict{age}{secure}");
        HeaderValue::from_str(&text).expect("a token is plain text")
    }

    fn with_session(&self, mut response: Response, token: &str, remember: bool) -> Response {
        let cookie = if remember {
            self.cookie(&format!("{token}{REMEMBER}"), Some(90 * 24 * 60 * 60))
        } else {
            self.cookie(token, None)
        };
        response.headers_mut().append(header::SET_COOKIE, cookie);
        response
    }

    fn token(&self, headers: &HeaderMap) -> Option<String> {
        let name = self.cookie_name();
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, token)| token.strip_suffix(REMEMBER).unwrap_or(token).to_owned())
    }

    /// Whether the cookie of a request is one to keep.
    fn remembers(&self, headers: &HeaderMap) -> bool {
        let kept = format!("{REMEMBER};");
        let name = format!("{}=", self.cookie_name());
        headers.get_all(header::COOKIE).iter().any(|value| {
            let value = value.to_str().unwrap_or_default();
            let mut pairs = value.split(';').map(str::trim);
            pairs.any(|pair| pair.starts_with(&name) && format!("{pair};").ends_with(&kept))
        })
    }

    /// Who holds the cookie.
    async fn caller(&self, headers: &HeaderMap) -> Result<(String, Caller), ApiError> {
        let token = self.token(headers).ok_or(ApiError::SignedOut)?;
        match self.backend.session(&token).await? {
            Caller::User(id) => Ok((token, Caller::User(id))),
            _ => Err(ApiError::SignedOut),
        }
    }

    /// Counts an attempt at a password under each of `keys`, or says how long to
    /// wait.
    fn attempt(&self, keys: &[(&str, u32)]) -> Result<(), Response> {
        let now = Instant::now();
        for (key, most) in keys {
            if let Err(wait) = self.attempts.attempt((*key).to_owned(), *most, now) {
                return Err(too_many(wait));
            }
        }
        Ok(())
    }
}

fn too_many(wait: Duration) -> Response {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    let mut response = refusal(
        StatusCode::TOO_MANY_REQUESTS,
        &ApiError::Forbidden(Code::TooManyAttempts.with(&[&minutes])),
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(wait.as_secs()));
    response
}

/// One IPv6 host has a whole /64 to guess from.
fn network(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
        },
        v4 => v4,
    }
}

#[derive(Deserialize)]
struct SignIn {
    name: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

async fn sign_in(State(server): State<Server>, request: Request) -> Response {
    let headers = request.headers().clone();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .copied();
    let body = match read(request, SIGN_IN_BODY).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Ok(SignIn {
        name,
        password,
        remember,
    }) = serde_json::from_str(&body)
    else {
        return failed(ApiError::Invalid("A name and a password.".into()));
    };
    let peer = peer.map_or(IpAddr::from([0, 0, 0, 0]), |ConnectInfo(a)| a.ip());
    let address = proxy::client(peer, &headers, &server.options.trusted_proxies);
    let from = network(address);
    let lower: String = name.trim().to_lowercase().chars().take(64).collect();
    let pair = format!("pair {from} {lower}");
    if let Err(response) = server.attempt(&[
        (&format!("from {from}"), 60),
        (&pair, 10),
        (&format!("name {lower}"), 100),
    ]) {
        return response;
    }
    let Ok(_one) = server.signing_in.try_acquire() else {
        return too_many(Duration::from_secs(5));
    };
    let answer = server.backend.sign_in(&name, &password).await;
    server
        .backend
        .note_sign_in(&name, address, from, answer.as_ref().err())
        .await;
    match answer {
        Ok(token) => {
            server.attempts.clear(&pair);
            // The session that the browser held until now is over.
            if let Some(old) = server.token(&headers) {
                let _ = server.backend.end_session(&old).await;
            }
            server.with_session(json(StatusCode::OK, "null".into()), &token, remember)
        }
        Err(error) => failed(error),
    }
}

async fn sign_out(State(server): State<Server>, headers: HeaderMap) -> Response {
    if let Some(token) = server.token(&headers)
        && let Err(error) = server.backend.sign_out(&token).await
    {
        return failed(error);
    }
    let mut response = json(StatusCode::OK, "null".into());
    let cookie = server.cookie("", Some(0));
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

/// The body as text, at most `most` bytes and not slower than [`SLOW`].
async fn read(request: Request, most: usize) -> Result<String, Response> {
    let reading = axum::body::to_bytes(request.into_body(), most);
    let bytes: Bytes = match tokio::time::timeout(SLOW, reading).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => {
            return Err(refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                &ApiError::Invalid("This is too large.".into()),
            ));
        }
        Err(_) => {
            return Err(refusal(
                StatusCode::REQUEST_TIMEOUT,
                &ApiError::Timeout("The request came too slowly.".into()),
            ));
        }
    };
    String::from_utf8(bytes.to_vec())
        .map_err(|_| failed(ApiError::Invalid("This is not text.".into())))
}

async fn call(
    State(server): State<Server>,
    Path(name): Path<String>,
    request: Request,
) -> Response {
    // Before the body is read: a stranger sends nothing large.
    if token::has(request.headers()) {
        return token::call(&server, &name, request).await;
    }
    let remember = server.remembers(request.headers());
    let (_, who) = match server.caller(request.headers()).await {
        Ok(found) => found,
        Err(error) => return failed(error),
    };
    let body = match read(request, BODY).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let password = name == relay_api::access::ChangePassword::NAME;
    // A stolen session must not be a way to guess the password at leisure.
    if password
        && let Caller::User(id) = who
        && let Err(response) = server.attempt(&[(&format!("change {}", id.0), 10)])
    {
        return response;
    }
    let answer = server.backend.call(&who, &name, &body).await;
    match answer {
        Ok(answer) => {
            let response = json(StatusCode::OK, answer);
            // A new password ended every session, this one too: a new one for it.
            match who {
                Caller::User(id) if password => match server.backend.new_session(id).await {
                    Ok(token) => server.with_session(response, &token, remember),
                    Err(error) => failed(error),
                },
                _ => response,
            }
        }
        Err(error) => failed(error),
    }
}

/// Frees a place among the live sockets when it ends.
struct Place(Server, i64);

impl Drop for Place {
    fn drop(&mut self) {
        let mut sockets = self.0.sockets.lock().unwrap();
        if let Some(count) = sockets.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                sockets.remove(&self.1);
            }
        }
    }
}

impl Server {
    fn place(&self, user: i64) -> Option<Place> {
        let mut sockets = self.sockets.lock().unwrap();
        if sockets.values().sum::<usize>() >= SOCKETS
            || sockets.get(&user).is_some_and(|n| *n >= SOCKETS_EACH)
        {
            return None;
        }
        *sockets.entry(user).or_default() += 1;
        Some(Place(self.clone(), user))
    }
}

async fn listen(
    State(server): State<Server>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let (token, who) = match server.caller(&headers).await {
        Ok(found) => found,
        Err(error) => return failed(error),
    };
    let Caller::User(id) = who else {
        return failed(ApiError::SignedOut);
    };
    let Some(place) = server.place(id.0) else {
        return too_many(Duration::from_secs(60));
    };
    upgrade
        .max_message_size(live::FRAME)
        .max_frame_size(live::FRAME)
        .on_upgrade(move |socket| async move {
            live::run(server, token, Caller::User(id), socket).await;
            drop(place);
        })
}

async fn page(
    State(server): State<Server>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") {
        return failed(ApiError::NotFound("There is nothing here.".into()));
    }
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if let Some(file) = assets::named(path, &headers) {
        return file;
    }
    // Decided here and not in the console, so that only one of the two is loaded.
    match server.caller(&headers).await {
        Err(ApiError::SignedOut) => assets::sign_in(),
        _ => assets::serve(path, &headers),
    }
}
