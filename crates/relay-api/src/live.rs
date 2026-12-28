//! What goes on by itself, until the screen has seen enough.

use crate::decode::Call;
use crate::kv::KeyRow;
use crate::monitor::{Event, Sample};
use crate::{ApiError, Blob, ClusterId, Needs, Right, Time};
use serde::{Deserialize, Serialize};

/// What to listen to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Listen {
    /// Messages on these subjects as they pass. This is a subscription: it counts
    /// as somebody listening, so a request on them no longer fails at once.
    Messages {
        cluster: ClusterId,
        subjects: Vec<String>,
    },
    /// Traffic rates, about every two seconds.
    Rates { cluster: ClusterId },
    /// Advisories, and what Relay noticed.
    Events { cluster: ClusterId },
    /// Changes in a bucket.
    Keys {
        cluster: ClusterId,
        bucket: String,
        pattern: String,
    },
    /// Remote calls, as the profiles describe them. Records while it is open.
    Calls { cluster: ClusterId },
}

impl Listen {
    /// Contents need more than figures.
    pub fn needs(&self) -> Needs {
        Needs::On(match self {
            Self::Rates { .. } | Self::Events { .. } => Right::View,
            Self::Messages { .. } | Self::Keys { .. } | Self::Calls { .. } => Right::Read,
        })
    }

    pub fn cluster(&self) -> ClusterId {
        match self {
            Self::Messages { cluster, .. }
            | Self::Rates { cluster }
            | Self::Events { cluster }
            | Self::Keys { cluster, .. }
            | Self::Calls { cluster } => *cluster,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum LiveEvent {
    /// It runs.
    Started,
    Message(LiveMessage),
    Rates(Sample),
    Event(Event),
    Key(KeyRow),
    /// A new call, or a known one with news.
    Call(Call),
    /// So many were left out, because they came faster than they were taken.
    Dropped {
        count: u64,
    },
    /// The way to the backend was lost for a while and is back. What passed in
    /// between is missing. Told by the transport, never by the backend.
    Interrupted,
    /// It is over, with the reason if it was not asked for.
    Ended {
        error: Option<ApiError>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveMessage {
    /// Counts up from 1 for each listener.
    pub nr: u64,
    pub at: Time,
    pub subject: String,
    pub reply: Option<String>,
    pub headers: Vec<(String, String)>,
    /// The size of the body, which may be longer than what is here.
    pub size: u64,
    pub body: Blob,
    pub preview: String,
    pub format: String,
}

/// What a browser says over the server's live socket. One socket carries many
/// listeners, told apart by ids of the browser's choosing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum SocketAsk {
    Listen { id: u64, what: Listen },
    Stop { id: u64 },
}

/// What the server says there: an event of one listener.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SocketEvent {
    pub id: u64,
    pub event: LiveEvent,
}
