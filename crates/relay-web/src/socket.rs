//! One WebSocket for all listeners, opened while there is one, and opened again
//! after it is lost, a little later each time.

use crate::transport::{SignedOut, post};
use relay_api::live::{SocketAsk, SocketEvent};
use relay_api::{ApiError, Listen, LiveEvent};
use relay_ui::Sink;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{MessageEvent, WebSocket};

const FIRST: i32 = 500;
const LONGEST: i32 = 30_000;

struct Open {
    socket: WebSocket,
    // Kept as long as the socket may call them.
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut()>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
    }
}

#[derive(Default)]
struct State {
    open: Option<Open>,
    /// Who listens, by the id that the server is told.
    listeners: BTreeMap<u64, (Listen, Rc<Sink>)>,
    last: u64,
    /// How long to wait before the next try; 0 after a connection that held.
    wait: i32,
    waiting: bool,
    /// Whether the socket that is open, or the last one, ever got through.
    through: bool,
    /// Who listened when a socket was lost, and has to be told once it is back.
    cut_off: BTreeSet<u64>,
    signed_out: SignedOut,
}

#[derive(Clone, Default)]
pub(crate) struct Live(Rc<RefCell<State>>);

/// Ends one listener when it is dropped.
struct Guard(Live, u64);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.stop(self.1);
    }
}

fn send(socket: &WebSocket, ask: &SocketAsk) {
    if socket.ready_state() == WebSocket::OPEN
        && let Ok(text) = serde_json::to_string(ask)
    {
        let _ = socket.send_with_str(&text);
    }
}

fn address() -> Option<String> {
    let location = web_sys::window()?.location();
    let scheme = if location.protocol().ok()? == "https:" {
        "wss"
    } else {
        "ws"
    };
    Some(format!("{scheme}://{}/api/live", location.host().ok()?))
}

impl Live {
    pub fn listen(
        &self,
        what: Listen,
        sink: Sink,
        signed_out: SignedOut,
    ) -> Box<dyn std::any::Any> {
        let id = {
            let mut state = self.0.borrow_mut();
            state.signed_out = signed_out;
            state.last += 1;
            let id = state.last;
            state.listeners.insert(id, (what.clone(), Rc::new(sink)));
            if let Some(open) = &state.open {
                send(&open.socket, &SocketAsk::Listen { id, what });
            }
            id
        };
        self.connect();
        Box::new(Guard(self.clone(), id))
    }

    fn stop(&self, id: u64) {
        let mut state = self.0.borrow_mut();
        if state.listeners.remove(&id).is_none() {
            return;
        }
        if let Some(open) = &state.open {
            send(&open.socket, &SocketAsk::Stop { id });
        }
        state.cut_off.remove(&id);
        if state.listeners.is_empty() {
            state.open = None;
            state.through = false;
        }
    }

    /// Drops everything, on signing out.
    pub fn close(&self) {
        let mut state = self.0.borrow_mut();
        state.listeners.clear();
        state.cut_off.clear();
        state.through = false;
        state.open = None;
        state.wait = 0;
    }

    fn connect(&self) {
        {
            let state = self.0.borrow();
            if state.open.is_some() || state.waiting || state.listeners.is_empty() {
                return;
            }
        }
        let Some(socket) = address().and_then(|address| WebSocket::new(&address).ok()) else {
            self.lost();
            return;
        };
        let live = self.clone();
        let open = Closure::new(move || live.opened());
        let live = self.clone();
        let message = Closure::new(move |event: MessageEvent| {
            if let Some(text) = event.data().as_string() {
                live.told(&text);
            }
        });
        let live = self.clone();
        let close = Closure::new(move || live.lost());
        socket.set_onopen(Some(open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(close.as_ref().unchecked_ref()));
        self.0.borrow_mut().open = Some(Open {
            socket,
            _open: open,
            _message: message,
            _close: close,
        });
    }

    fn opened(&self) {
        let told: Vec<(u64, Rc<Sink>)> = {
            let mut state = self.0.borrow_mut();
            state.wait = 0;
            state.through = true;
            if let Some(open) = &state.open {
                for (id, (what, _)) in &state.listeners {
                    let what = what.clone();
                    send(&open.socket, &SocketAsk::Listen { id: *id, what });
                }
            }
            let cut_off = std::mem::take(&mut state.cut_off);
            cut_off
                .into_iter()
                .filter_map(|id| Some((id, state.listeners.get(&id)?.1.clone())))
                .collect()
        };
        // Not borrowed while the screens are told: they may stop listening.
        for (id, sink) in told {
            if !sink(LiveEvent::Interrupted) {
                self.stop(id);
            }
        }
    }

    fn told(&self, text: &str) {
        let Ok(SocketEvent { id, event }) = serde_json::from_str(text) else {
            return;
        };
        let ended = matches!(event, LiveEvent::Ended { .. });
        // Not borrowed while the screen is told: it may stop listening.
        let sink = self.0.borrow().listeners.get(&id).map(|(_, s)| s.clone());
        let Some(sink) = sink else {
            return;
        };
        if !sink(event) || ended {
            self.stop(id);
        }
    }

    /// The socket is gone: try again later, unless it is because the session ended.
    fn lost(&self) {
        let wait = {
            let mut state = self.0.borrow_mut();
            // Not dropped here: this runs inside one of its own closures.
            let gone = state.open.take();
            wasm_bindgen_futures::spawn_local(async move { drop(gone) });
            // A socket that never got through had nothing to lose.
            if std::mem::take(&mut state.through) {
                let listening: Vec<u64> = state.listeners.keys().copied().collect();
                state.cut_off.extend(listening);
            }
            if state.listeners.is_empty() || state.waiting {
                return;
            }
            state.waiting = true;
            state.wait = (state.wait * 2).clamp(FIRST, LONGEST);
            // Not all browsers come back in the same instant.
            state.wait + (js_sys::Math::random() * f64::from(state.wait) * 0.3) as i32
        };
        let live = self.clone();
        let again = Closure::once_into_js(move || {
            wasm_bindgen_futures::spawn_local(live.again());
        });
        if let Some(window) = web_sys::window() {
            let _ = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(again.unchecked_ref(), wait);
        }
    }

    /// A refused socket does not say why, so it is asked who is signed in.
    async fn again(self) {
        let who = post("/api/WhoAmI".into(), "{}".into()).await;
        if who == Err(ApiError::SignedOut) {
            let (sinks, signed_out) = {
                let mut state = self.0.borrow_mut();
                state.waiting = false;
                let listeners = std::mem::take(&mut state.listeners);
                (listeners, state.signed_out.clone())
            };
            for (_, sink) in sinks.values() {
                sink(LiveEvent::Ended {
                    error: Some(ApiError::SignedOut),
                });
            }
            signed_out.tell();
            return;
        }
        self.0.borrow_mut().waiting = false;
        self.connect();
    }
}
