//! The live socket: many listeners of one signed-in browser over one WebSocket.

use crate::Server;
use axum::extract::ws::{Message, WebSocket};
use relay_api::Code;
use relay_api::live::{SocketAsk, SocketEvent};
use relay_api::{ApiError, Caller, Listen, LiveEvent};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Listeners of one socket.
const LISTENERS: usize = 16;
/// The largest frame a browser may send.
pub(crate) const FRAME: usize = 64 * 1024;
/// How often it is asked again whether the listening is still allowed.
const CHECK: Duration = Duration::from_secs(15);
const PING: Duration = Duration::from_secs(20);
/// A browser that says nothing, not even a pong, for this long is gone.
const SILENT: Duration = Duration::from_secs(60);
/// A browser that takes nothing for this long is let go.
const STUCK: Duration = Duration::from_secs(30);

struct Listening {
    what: Listen,
    forward: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.forward.abort();
    }
}

async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        tokio::time::timeout(STUCK, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn tell(socket: &mut WebSocket, id: u64, event: LiveEvent) -> bool {
    match serde_json::to_string(&SocketEvent { id, event }) {
        Ok(text) => send(socket, Message::text(text)).await,
        Err(error) => {
            tracing::error!(%error, "an event");
            true
        }
    }
}

fn ended(error: ApiError) -> LiveEvent {
    LiveEvent::Ended { error: Some(error) }
}

pub(crate) async fn run(server: Server, token: String, who: Caller, mut socket: WebSocket) {
    let mut listening: HashMap<u64, Listening> = HashMap::new();
    let (events, mut told) = mpsc::channel::<(u64, LiveEvent)>(256);
    let mut check = tokio::time::interval(server.options.live_check.unwrap_or(CHECK));
    let mut ping = tokio::time::interval(PING);
    let mut heard = Instant::now();
    let mut stop = server.stop.subscribe();
    loop {
        tokio::select! {
            // The guard that `wait_for` gives must not be held over what follows.
            () = async { let _ = stop.wait_for(|stop| *stop).await; } => break,
            incoming = socket.recv() => {
                heard = Instant::now();
                let text = match incoming {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                };
                match serde_json::from_str(&text) {
                    Ok(SocketAsk::Stop { id }) => drop(listening.remove(&id)),
                    Ok(SocketAsk::Listen { id, what }) => {
                        let refused = if listening.contains_key(&id) {
                            Some(ApiError::Invalid("This id listens already.".into()))
                        } else if listening.len() >= LISTENERS {
                            Some(ApiError::Invalid("Too many things are being listened to.".into()))
                        } else {
                            match server.backend.listen(&who, what.clone()).await {
                                Ok(mut listener) => {
                                    let events = events.clone();
                                    // Waits when the browser is slow; the listener counts what it drops.
                                    let forward = tokio::spawn(async move {
                                        while let Some(event) = listener.next().await {
                                            if events.send((id, event)).await.is_err() {
                                                break;
                                            }
                                        }
                                    });
                                    listening.insert(id, Listening { what, forward });
                                    None
                                }
                                Err(error) => Some(error),
                            }
                        };
                        if let Some(error) = refused
                            && !tell(&mut socket, id, ended(error)).await
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            Some((id, event)) = told.recv() => {
                // What was still on its way from a stopped listener is not sent.
                if !listening.contains_key(&id) {
                    continue;
                }
                if matches!(event, LiveEvent::Ended { .. }) {
                    listening.remove(&id);
                }
                if !tell(&mut socket, id, event).await {
                    break;
                }
            }
            _ = check.tick() => {
                let signed_in = matches!(server.backend.session(&token).await, Ok(caller) if caller == who);
                let mut over = Vec::new();
                for (id, one) in &listening {
                    if !signed_in {
                        over.push((*id, ApiError::SignedOut));
                    } else if !server.backend.may_listen(&who, &one.what).await {
                        over.push((*id, ApiError::Forbidden(Code::NoLongerSee.say())));
                    }
                }
                for (id, error) in over {
                    listening.remove(&id);
                    if !tell(&mut socket, id, ended(error)).await {
                        break;
                    }
                }
                if !signed_in {
                    break;
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT || !send(&mut socket, Message::Ping(Default::default())).await {
                    break;
                }
            }
        }
    }
    let _ = send(&mut socket, Message::Close(None)).await;
}
