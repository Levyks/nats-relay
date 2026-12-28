//! Asking the backend.

use relay_api::{ApiError, Listen, LiveEvent, Op};
use sagui::prelude::*;
use std::pin::Pin;
use std::rc::Rc;

/// An answer on its way. It may move between threads on the desktop, where tokio
/// runs it; in a browser it cannot.
#[cfg(not(target_arch = "wasm32"))]
pub type Reply<T, E = ApiError> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;
#[cfg(target_arch = "wasm32")]
pub type Reply<T, E = ApiError> = Pin<Box<dyn Future<Output = Result<T, E>>>>;

/// Takes events, and answers `false` once nobody wants more.
pub type Sink = Box<dyn Fn(LiveEvent) -> bool + Send>;

/// How questions reach the backend.
pub trait Transport: 'static {
    /// Asks the question `name`, both ways as JSON.
    fn call(&self, name: &'static str, body: String) -> Reply<String>;

    /// Listens until the returned value is dropped or `sink` answers `false`. An
    /// `Ended` is the last event.
    fn listen(&self, what: Listen, sink: Sink) -> Box<dyn std::any::Any>;

    /// Whether people sign in, which nobody does on the desktop.
    fn signs_in(&self) -> bool {
        false
    }

    /// Told when nobody is signed in, to bring the page where people do that. It is
    /// not one of these screens.
    fn signed_out(&self) {}

    /// Where programs reach the server, such as `https://relay.example`, without a
    /// slash at the end. Only asked where people sign in.
    fn address(&self) -> String {
        "http://relay.example:8480".into()
    }

    fn sign_out(&self) -> Reply<()> {
        Box::pin(async { Ok(()) })
    }
}

/// Asks questions. A copy asks through the same transport.
#[derive(Clone)]
pub struct Client(Rc<dyn Transport>);

impl Client {
    pub fn new(transport: impl Transport) -> Self {
        Self(Rc::new(transport))
    }

    /// The future does not borrow, so it goes into `load` and `task` as it is.
    pub fn call<O: Op>(&self, op: O) -> Reply<O::Out> {
        let answer = match serde_json::to_string(&op) {
            Ok(body) => self.0.call(O::NAME, body),
            Err(error) => {
                let error = ApiError::Internal(error.to_string());
                return Box::pin(async move { Err(error) });
            }
        };
        Box::pin(async move {
            let text = answer.await?;
            serde_json::from_str(&text)
                .map_err(|error| ApiError::Internal(format!("{}: {error}", O::NAME)))
        })
    }

    pub fn transport(&self) -> &dyn Transport {
        &*self.0
    }

    /// Listens for as long as the view that calls this is there. Events come in
    /// batches, at most one a frame; the oldest of more than `room` are dropped,
    /// which [`Batch::dropped`] tells.
    pub fn listen(
        &self,
        what: Listen,
        room: usize,
        receive: impl FnMut(Batch<LiveEvent>) + 'static,
    ) {
        let ui = ui_dispatcher().expect("listening needs a mounted view");
        let sender = ui.batches(room, receive);
        let guard = self
            .0
            .listen(what, Box::new(move |event| sender.send(event).is_ok()));
        on_cleanup(move || drop(guard));
    }
}
