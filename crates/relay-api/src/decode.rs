//! Schemas, and the rules that say how to read a message.

use crate::messages::{Payload, Step};
use crate::{Blob, ClusterId, Time};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaFile {
    /// The path others import it by, such as `shop/v1/orders.proto`.
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schema {
    pub path: String,
    pub package: String,
    pub messages: Vec<String>,
    pub methods: Vec<Method>,
    pub changed: Time,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Method {
    /// `package.Service/Method`.
    pub path: String,
    pub input: String,
    pub output: String,
    pub client_streams: bool,
    pub server_streams: bool,
}

/// How messages of a batch are told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Prefix {
    #[default]
    Varint,
    U32Le,
    U32Be,
}

/// A rule for plain messages and keys. The first that fits wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    /// A subject with wildcards. `$KV.bucket.key` for keys.
    pub pattern: String,
    pub format: Format,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Format {
    /// Find out from the bytes.
    Guess,
    Json,
    Text,
    Binary,
    Protobuf {
        type_name: String,
        reply_type: Option<String>,
    },
}

/// How a system does remote calls over NATS: which part of a subject names the
/// method, and which headers say the rest. A template names tokens in braces, as in
/// `rpc.{service}.{caller}.{method}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CallRules {
    /// The subject of a call. Needs `{method}`.
    pub call: String,
    /// The package of the services, for method names without one.
    pub package: String,
    /// How the token `{method}` is made, from `{service}` and `{method}`.
    pub method_token: String,
    /// Headers. Empty means there is none.
    pub method_header: String,
    pub call_id_header: String,
    pub status_header: String,
    pub frame_header: String,
    pub sequence_header: String,
    pub count_header: String,
    /// The message type of a reply that reports an error.
    pub error_type: String,
    pub control_type: String,
    pub open_type: String,
    /// The subjects of the frames to and from the callee.
    pub up: String,
    pub down: String,
    pub batch: Prefix,
    /// With `down` empty, watch every reply inbox (`_INBOX.>`), so that replies are
    /// seen.
    #[serde(default)]
    pub inboxes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// 0 for a new one.
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub calls: Option<CallRules>,
    pub mappings: Vec<Mapping>,
}

/// What Relay makes of a subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub profile: Option<String>,
    pub format: Format,
    pub method: Option<Method>,
    pub tokens: Vec<(String, String)>,
    /// How it was found, step by step, with what does not add up as `problem`.
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From the caller.
    Up,
    /// To the caller.
    Down,
}

/// One message of a call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    /// Milliseconds after the first one.
    pub after_ms: f64,
    pub direction: Direction,
    pub kind: FrameKind,
    pub subject: String,
    pub headers: Vec<(String, String)>,
    pub payload: Payload,
    pub seq: Option<u64>,
    pub count: u32,
    /// The sequence that should have come, where one is missing.
    pub expected: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind {
    Request,
    Reply,
    Open,
    Ack,
    Data,
    Control,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    Running,
    Ok,
    /// The code and the text of the callee.
    Error {
        code: i64,
        text: String,
    },
    /// Frames are missing.
    Gap,
    NoReply,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub at: Time,
    pub subject: String,
    /// `None` for one that no schema describes.
    pub method: Option<Method>,
    /// The `{caller}` token of the subject, if the template names one.
    pub caller: Option<String>,
    pub outcome: Outcome,
    pub duration_ms: Option<f64>,
    pub frames: u32,
}

/// Frames recorded elsewhere, in the order of time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapturedFrame {
    pub after_ms: f64,
    pub subject: String,
    pub reply: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Blob,
}

crate::op::ops! {
    SchemaList { cluster: ClusterId } -> Vec<Schema>, View;
    SchemaSource { cluster: ClusterId, path: String } -> String, View;
    /// Adds and replaces files, all of them or none. Imports are looked for among
    /// these, those there already and Google's own.
    SchemaAdd { cluster: ClusterId, files: Vec<SchemaFile> } -> (), Configure;
    SchemaDelete { cluster: ClusterId, path: String } -> (), Configure;
    /// Every message type, by full name.
    TypeNames { cluster: ClusterId } -> Vec<String>, View;
    /// An example of a type as JSON, with every field.
    TypeExample { cluster: ClusterId, type_name: String } -> String, View;

    ProfileList { cluster: ClusterId } -> Vec<Profile>, View;
    /// Answers the id.
    ProfileSave { cluster: ClusterId, profile: Profile } -> i64, Configure;
    ProfileDelete { cluster: ClusterId, id: i64 } -> (), Configure;
    /// Puts the profiles in the order of `ids`; the first that fits a subject wins.
    ProfileSetOrder { cluster: ClusterId, ids: Vec<i64> } -> (), Configure;
    /// With `draft`, as if that profile were the only one.
    SubjectResolve {
        cluster: ClusterId,
        subject: String,
        headers: Vec<(String, String)>,
        draft: Option<Profile>,
    } -> Resolved, View;
    /// Reads bytes as if they came on `subject`.
    DecodeBytes {
        cluster: ClusterId,
        subject: String,
        headers: Vec<(String, String)>,
        body: Blob,
        type_name: Option<String>,
    } -> Payload, View;

    /// The calls recorded since the caller began to, newest first.
    CallList { cluster: ClusterId, search: String, limit: u32 } -> Vec<Call>, View;
    CallFrames { cluster: ClusterId, id: String } -> Vec<Frame>, View;
    /// Puts a call together from captured frames and answers its id.
    CallImport { cluster: ClusterId, frames: Vec<CapturedFrame> } -> String, View;
    CallsClear { cluster: ClusterId } -> (), View;
}
