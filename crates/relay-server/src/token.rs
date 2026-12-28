//! Programs that show an access token instead of a cookie.

use crate::{BODY, Server, failed, json, read, too_many};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use relay_api::{ApiError, Caller, TokenId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Questions of one token at the same time. Further ones wait, for so long.
const AT_ONCE: usize = 4;
const WAIT: Duration = Duration::from_secs(20);
/// Questions of one token in the window of the limiter, five minutes: two each second.
const MOST: u32 = 600;

/// The places of each token that asks something now.
#[derive(Default)]
pub(crate) struct Programs(Mutex<HashMap<i64, Arc<Semaphore>>>);

impl Programs {
    fn places(&self, TokenId(id): TokenId) -> Arc<Semaphore> {
        let mut all = self.0.lock().unwrap();
        // Only those that somebody holds are worth keeping.
        all.retain(|_, places| Arc::strong_count(places) > 1);
        let places = all.entry(id);
        places
            .or_insert_with(|| Arc::new(Semaphore::new(AT_ONCE)))
            .clone()
    }
}

/// Whether the request shows a token. Then it is that which counts, and never a cookie
/// beside it. A proxy in front of Relay may have a sign-in of its own, and a browser sends
/// that along with the cookie.
pub(crate) fn has(headers: &HeaderMap) -> bool {
    shown(headers)
        .is_some_and(|token| token.starts_with("relay_") || !headers.contains_key(header::COOKIE))
}

/// Whether this is an address for programs, asked as they do.
pub(crate) fn is_for_programs(path: &str, headers: &HeaderMap) -> bool {
    let question = path
        .strip_prefix("/api/")
        .is_some_and(|name| !matches!(name, "sign-in" | "sign-out" | "live"));
    path == "/mcp" || (question && has(headers))
}

fn shown(headers: &HeaderMap) -> Option<&str> {
    let text = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = text.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("Bearer")
        .then_some(token.trim())
}

/// A place among the questions of a token.
pub(crate) struct Place(
    #[allow(dead_code, reason = "it counts until dropped")] OwnedSemaphorePermit,
);

/// Who holds the token of a request, and a place for what they ask.
pub(crate) async fn caller(
    server: &Server,
    headers: &HeaderMap,
) -> Result<(Caller, Place), Response> {
    let who = match shown(headers) {
        Some(secret) => server.backend.token(secret).await.map_err(failed)?,
        None => Caller::Nobody,
    };
    let Caller::Token(id, _) = who else {
        return Err(refused());
    };
    server.attempt(&[(&format!("token {}", id.0), MOST)])?;
    let places = server.programs.places(id);
    match tokio::time::timeout(WAIT, places.acquire_owned()).await {
        Ok(Ok(place)) => Ok((who, Place(place))),
        _ => Err(too_many(WAIT)),
    }
}

fn refused() -> Response {
    let mut response = failed(ApiError::SignedOut);
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

/// Answers a question of a program.
pub(crate) async fn call(server: &Server, name: &str, request: Request) -> Response {
    let (who, _place) = match caller(server, request.headers()).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let body = match read(request, BODY).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match server.backend.call(&who, name, &body).await {
        Ok(answer) => json(StatusCode::OK, answer),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bearer_token_is_one() {
        let of = |text: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, HeaderValue::from_static(text));
            shown(&headers).map(str::to_owned)
        };
        assert_eq!(of("Bearer relay_a").as_deref(), Some("relay_a"));
        assert_eq!(of("bearer  relay_a").as_deref(), Some("relay_a"));
        assert_eq!(of("Basic relay_a"), None);
        assert_eq!(of("relay_a"), None);
    }

    #[test]
    fn places_are_forgotten_when_nobody_holds_them() {
        let programs = Programs::default();
        let first = programs.places(TokenId(1));
        assert!(Arc::ptr_eq(&first, &programs.places(TokenId(1))));
        drop(first);
        programs.places(TokenId(2));
        assert_eq!(programs.0.lock().unwrap().len(), 1);
    }
}
