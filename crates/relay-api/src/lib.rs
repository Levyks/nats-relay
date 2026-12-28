//! The contract between Relay's screens and its backend.
//!
//! A question is a struct that implements [`Op`]: it names its answer and what the
//! caller must be allowed to do. The desktop hands it to the backend in the same
//! process, the browser sends it to the server, and both end in the same
//! [`Handle`] after the same check. Each area of the console has its own file.

pub mod access;
pub mod audit;
pub mod clusters;
pub mod decode;
pub mod jetstream;
pub mod kv;
pub mod live;
pub mod messages;
pub mod monitor;
mod op;
mod rights;
pub mod said;

pub use access::{Caller, TokenId, User, UserId};
pub use clusters::ClusterId;
pub use live::{Listen, LiveEvent};
pub use op::{ApiError, Gate, Handle, Needs, Op};
pub use rights::{Right, Rights};
pub use said::Code;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Milliseconds since 1970, UTC.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct Time(pub i64);

/// Bytes, sent as base64.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub struct Blob(pub Vec<u8>);

impl std::fmt::Debug for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Blob({} bytes)", self.0.len())
    }
}

impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD
            .decode(text)
            .map(Blob)
            .map_err(serde::de::Error::custom)
    }
}

/// Hands a question to the area that has it.
pub async fn dispatch<H>(
    handler: &H,
    who: &Caller,
    name: &str,
    body: &str,
) -> Result<String, ApiError>
where
    H: access::Handler
        + clusters::Handler
        + decode::Handler
        + jetstream::Handler
        + kv::Handler
        + messages::Handler
        + monitor::Handler,
{
    macro_rules! areas {
        ($($area:ident)*) => {
            $(if $area::has(name) {
                return $area::dispatch(handler, who, name, body).await;
            })*
        };
    }
    areas!(access clusters decode jetstream kv messages monitor);
    Err(ApiError::Invalid(format!("no such operation: {name}")))
}

/// The question as Relay understands it, with every field by its name; `None` for one that
/// makes no sense. What a request looks like may differ: a list of the values also does.
pub fn as_read(name: &str, body: &str) -> Option<String> {
    access::as_read(name, body)
        .or_else(|| clusters::as_read(name, body))
        .or_else(|| decode::as_read(name, body))
        .or_else(|| jetstream::as_read(name, body))
        .or_else(|| kv::as_read(name, body))
        .or_else(|| messages::as_read(name, body))
        .or_else(|| monitor::as_read(name, body))
}

/// Whether there is a question of this name.
pub fn is_op(name: &str) -> bool {
    access::has(name)
        || clusters::has(name)
        || decode::has(name)
        || jetstream::has(name)
        || kv::has(name)
        || messages::has(name)
        || monitor::has(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blob_survives_json() {
        let blob = Blob(vec![0, 255, 10]);
        let json = serde_json::to_string(&blob).unwrap();
        assert_eq!(json, "\"AP8K\"");
        assert_eq!(serde_json::from_str::<Blob>(&json).unwrap(), blob);
    }
}
