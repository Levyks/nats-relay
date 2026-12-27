//! The files of the web console, with the compressed forms that `cargo xtask web`
//! made beside them.

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::borrow::Cow;

const NOT_BUILT: &str = "<!doctype html><meta charset=\"utf-8\"><title>Relay</title>\
<h1>The web console is not built</h1>\
<p>Run <code>cargo xtask web</code>, then build and start the server again.</p>";

#[cfg(not(debug_assertions))]
static EMBEDDED: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/assets.rs"));

#[cfg(not(debug_assertions))]
fn file(name: &str) -> Option<Cow<'static, [u8]>> {
    let (_, bytes) = EMBEDDED.iter().find(|(n, _)| *n == name)?;
    Some(Cow::Borrowed(bytes))
}

#[cfg(debug_assertions)]
fn file(name: &str) -> Option<Cow<'static, [u8]>> {
    // Only plain names of the one folder, so that no path leads out of it.
    let plain = !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !plain {
        return None;
    }
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/web");
    std::fs::read(std::path::Path::new(folder).join(name))
        .ok()
        .map(Cow::Owned)
}

fn kind(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn accepts(headers: &HeaderMap, coding: &str) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|part| {
            let mut pieces = part.split(';').map(str::trim);
            pieces.next() == Some(coding)
                && pieces.all(|p| !matches!(p, "q=0" | "q=0.0" | "q=0.00" | "q=0.000"))
        })
}

/// The page for who is not signed in, at whatever address was asked for.
pub(crate) fn sign_in() -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    // What the console consists of, which this page loads ahead.
    let index = file("index.html").unwrap_or_default();
    let index = String::from_utf8_lossy(&index);
    let files: Vec<&str> = index
        .split('"')
        .filter(|part| part.starts_with('/') && part.len() > 1)
        .collect();
    let page = include_str!("sign_in/page.html").replace("{console}", &files.join(" "));
    (headers, page).into_response()
}

/// What the sign-in page needs. Without a hash in their names they are asked for
/// each time, so that they always fit the page.
fn beside_sign_in(name: &str) -> Option<&'static str> {
    match name {
        "sign-in/style.css" => Some(include_str!("sign_in/style.css")),
        "sign-in/script.js" => Some(include_str!("sign_in/script.js")),
        _ => None,
    }
}

/// The file at `path`, if it is one and not a page.
pub(crate) fn named(path: &str, headers: &HeaderMap) -> Option<Response> {
    let asked = path.trim_start_matches('/');
    if let Some(text) = beside_sign_in(asked) {
        let headers = [
            (header::CONTENT_TYPE, kind(asked)),
            (header::CACHE_CONTROL, "no-cache"),
        ];
        return Some((headers, text).into_response());
    }
    (asked != "index.html" && file(asked).is_some()).then(|| serve(path, headers))
}

/// The file at `path`, or else the console, for every other path is one of its pages.
pub(crate) fn serve(path: &str, headers: &HeaderMap) -> Response {
    let asked = path.trim_start_matches('/');
    let (name, plain) = match file(asked).filter(|_| asked != "index.html") {
        Some(found) => (asked, Some(found)),
        None => ("index.html", file("index.html")),
    };
    let Some(mut bytes) = plain else {
        let headers = [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ];
        return (headers, NOT_BUILT).into_response();
    };
    // Everything but the page has the hash of its contents in its name.
    // The page is not kept: without a session the same address is the sign-in page.
    let cache = if name == "index.html" {
        "no-store"
    } else {
        "public, max-age=31536000, immutable"
    };
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, kind(name))
        .header(header::CACHE_CONTROL, cache)
        .header(header::VARY, "Accept-Encoding");
    for (coding, ending) in [("br", "br"), ("gzip", "gz")] {
        if accepts(headers, coding)
            && let Some(small) = file(&format!("{name}.{ending}"))
        {
            bytes = small;
            response = response.header(header::CONTENT_ENCODING, coding);
            break;
        }
    }
    let body = match bytes {
        Cow::Borrowed(bytes) => Body::from(bytes),
        Cow::Owned(bytes) => Body::from(bytes),
    };
    response.body(body).expect("the headers are valid")
}
