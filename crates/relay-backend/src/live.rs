//! What goes on by itself: a bounded queue between an area and a transport.

use crate::{Backend, Result};
use relay_api::{ApiError, Caller, Listen, LiveEvent};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Events that wait for a slow screen. Beyond this they are left out and counted.
const QUEUE: usize = 4096;

/// The end that a transport reads. Dropping it stops the work behind it.
pub struct Listener {
    events: mpsc::Receiver<LiveEvent>,
    dropped: Arc<AtomicU64>,
    work: JoinHandle<()>,
}

impl Listener {
    /// The next event, or `None` when it is over. What was left out is told first.
    pub async fn next(&mut self) -> Option<LiveEvent> {
        match self.dropped.swap(0, Ordering::Relaxed) {
            0 => self.events.recv().await,
            count => Some(LiveEvent::Dropped { count }),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.work.abort();
    }
}

/// The end that an area writes to.
#[derive(Clone)]
pub struct Tap {
    events: mpsc::Sender<LiveEvent>,
    dropped: Arc<AtomicU64>,
}

impl Tap {
    /// Counts what an area had to leave out before it got here. It is told with the
    /// next event that is read, and unlike an event it cannot itself be lost.
    pub fn left_out(&self, count: u64) {
        self.dropped.fetch_add(count, Ordering::Relaxed);
    }

    /// Never waits: what does not fit is counted. `false` when nobody listens any more.
    pub fn send(&self, event: LiveEvent) -> bool {
        match self.events.try_send(event) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

pub(crate) async fn start(backend: &Backend, who: &Caller, what: Listen) -> Result<Listener> {
    let (events, receiver) = mpsc::channel(QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let tap = Tap {
        events: events.clone(),
        dropped: dropped.clone(),
    };
    let (backend, who) = (backend.clone(), who.clone());
    let cluster = what.cluster();
    // Taken now, so that a change between here and the start is not missed.
    let mut changes = backend.hub.changes();
    let work = tokio::spawn(async move {
        let changed = async move {
            // A receiver that fell behind may have missed this cluster.
            while changes.recv().await.is_ok_and(|id| id != cluster) {}
        };
        let error = tokio::select! {
            over = run(&backend, &who, what, tap) => over.err(),
            () = changed => Some(ApiError::Unavailable(
                "The settings of this cluster changed, or it was forgotten.".into(),
            )),
        };
        // The last word waits for room, so that it always arrives.
        let _ = events.send(LiveEvent::Ended { error }).await;
    });
    Ok(Listener {
        events: receiver,
        dropped,
        work,
    })
}

/// Each area sends `Started` once it listens, and returns when it is over.
async fn run(backend: &Backend, who: &Caller, what: Listen, tap: Tap) -> Result<(), ApiError> {
    use crate::ops;
    #[cfg(feature = "testing")]
    if backend.idle.load(Ordering::Relaxed) {
        tap.send(LiveEvent::Started);
        return std::future::pending().await;
    }
    match what {
        Listen::Messages { cluster, subjects } => {
            ops::messages::listen(backend, who, cluster, subjects, tap).await
        }
        Listen::Keys {
            cluster,
            bucket,
            pattern,
        } => ops::kv::listen(backend, cluster, bucket, pattern, tap).await,
        Listen::Rates { cluster } => ops::monitor::listen_rates(backend, cluster, tap).await,
        Listen::Events { cluster } => ops::monitor::listen_events(backend, who, cluster, tap).await,
        Listen::Calls { cluster } => ops::decode::listen_calls(backend, who, cluster, tap).await,
    }
}
