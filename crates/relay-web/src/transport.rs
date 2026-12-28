//! Questions over `fetch`.

use crate::socket::Live;
use relay_api::Code;
use relay_api::{ApiError, Listen};
use relay_ui::{Reply, Sink, Transport};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Request, RequestCredentials, RequestInit, Response};

/// What is told that the session is over.
#[derive(Clone, Default)]
pub(crate) struct SignedOut(Rc<RefCell<Option<Told>>>);

type Told = Rc<dyn Fn()>;

impl SignedOut {
    pub fn set(&self, told: impl Fn() + 'static) {
        *self.0.borrow_mut() = Some(Rc::new(told));
    }

    pub fn tell(&self) {
        let told = self.0.borrow().clone();
        if let Some(told) = told {
            told();
        }
    }
}

#[derive(Default)]
pub(crate) struct Web {
    pub signed_out: SignedOut,
    live: Live,
}

fn offline(_: JsValue) -> ApiError {
    ApiError::Offline(Code::RelayUnreachable.say())
}

/// Sends `body` as JSON and gives the body of the answer.
pub(crate) async fn post(path: String, body: String) -> Result<String, ApiError> {
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_credentials(RequestCredentials::SameOrigin);
    init.set_body(&JsValue::from_str(&body));
    let request = Request::new_with_str_and_init(&path, &init).map_err(offline)?;
    request
        .headers()
        .set("Content-Type", "application/json")
        .map_err(offline)?;
    let window = web_sys::window().ok_or_else(|| offline(JsValue::NULL))?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(offline)?
        .dyn_into()
        .map_err(offline)?;
    let text = JsFuture::from(response.text().map_err(offline)?)
        .await
        .map_err(offline)?
        .as_string()
        .unwrap_or_default();
    if response.ok() {
        return Ok(text);
    }
    // The server sends the error as it is; a proxy in front of it may not.
    Err(serde_json::from_str(&text)
        .unwrap_or_else(|_| ApiError::Offline(Code::RelayAnswered.with(&[&response.status()]))))
}

impl Transport for Web {
    fn call(&self, name: &'static str, body: String) -> Reply<String> {
        let signed_out = self.signed_out.clone();
        Box::pin(async move {
            let answer = post(format!("/api/{name}"), body).await;
            // `WhoAmI` is how it is found out, so it tells nobody.
            if answer == Err(ApiError::SignedOut) && name != "WhoAmI" {
                signed_out.tell();
            }
            answer
        })
    }

    fn listen(&self, what: Listen, sink: Sink) -> Box<dyn std::any::Any> {
        self.live.listen(what, sink, self.signed_out.clone())
    }

    fn signs_in(&self) -> bool {
        true
    }

    /// That of the page, which the server of Relay brought.
    fn address(&self) -> String {
        web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .unwrap_or_default()
    }

    /// Without a session the server answers every address with its sign-in page.
    fn signed_out(&self) {
        self.live.close();
        if let Some(window) = web_sys::window() {
            let _ = window.location().reload();
        }
    }

    fn sign_out(&self) -> Reply<()> {
        self.live.close();
        Box::pin(async { post("/api/sign-out".into(), "{}".into()).await.map(drop) })
    }
}
