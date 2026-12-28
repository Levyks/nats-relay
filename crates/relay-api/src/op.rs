use crate::{Caller, ClusterId, Right};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;
use std::future::Future;

/// What a caller must be allowed to do. Checked by [`Gate`] before the handler runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// Nothing: signing in.
    Anyone,
    /// To be signed in. The handler checks whatever else there is to check.
    SignedIn,
    /// To run this console.
    Admin,
    /// This right on the cluster in the field `cluster`.
    On(Right),
}

/// A question to the backend, and its answer.
pub trait Op: Serialize + DeserializeOwned + Send + 'static {
    type Out: Serialize + DeserializeOwned + Send + 'static;
    const NAME: &'static str;
    const NEEDS: Needs;
    fn cluster(&self) -> Option<ClusterId>;
}

/// Answers one kind of question.
pub trait Handle<O: Op>: Sync {
    fn handle(&self, who: &Caller, op: O) -> impl Future<Output = Result<O::Out, ApiError>> + Send;
}

/// Decides who may ask what. Every question passes here first.
pub trait Gate: Sync {
    fn allow(
        &self,
        who: &Caller,
        needs: Needs,
        cluster: Option<ClusterId>,
    ) -> impl Future<Output = Result<(), ApiError>> + Send;
}

/// Why a question has no answer. The text is for the person at the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub enum ApiError {
    /// Nobody is signed in, or the session ended.
    SignedOut,
    /// Signed in, but not allowed to.
    Forbidden(String),
    NotFound(String),
    /// What was sent makes no sense.
    Invalid(String),
    /// It changed since it was read.
    Conflict(String),
    /// NATS did not answer in time. What was asked for may have happened.
    Timeout(String),
    /// Nobody listens on the subject.
    NoResponders,
    /// The cluster cannot be reached.
    Offline(String),
    /// NATS said no, in its own words.
    Nats(String),
    /// The cluster does not offer this, such as JetStream or monitoring.
    Unavailable(String),
    /// A fault of Relay's own.
    Internal(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => f.write_str("You are signed out."),
            Self::NoResponders => f.write_str("Nobody is listening on this subject."),
            Self::Forbidden(text)
            | Self::NotFound(text)
            | Self::Invalid(text)
            | Self::Conflict(text)
            | Self::Timeout(text)
            | Self::Offline(text)
            | Self::Nats(text)
            | Self::Unavailable(text)
            | Self::Internal(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ApiError {}

/// Reads the question, checks the caller, asks and writes the answer.
pub(crate) async fn run<O: Op, H: Handle<O> + Gate>(
    handler: &H,
    who: &Caller,
    body: &str,
) -> Result<String, ApiError> {
    let op: O = serde_json::from_str(body)
        .map_err(|error| ApiError::Invalid(format!("{}: {error}", O::NAME)))?;
    handler.allow(who, O::NEEDS, op.cluster()).await?;
    let answer = handler.handle(who, op).await?;
    serde_json::to_string(&answer).map_err(|error| ApiError::Internal(error.to_string()))
}

/// The question written again, by the names of its fields.
pub(crate) fn again<O: Op>(body: &str) -> Option<String> {
    let op: O = serde_json::from_str(body).ok()?;
    serde_json::to_string(&op).ok()
}

/// Declares the questions of an area.
///
/// `Name { field: Type } -> Answer, Needs;` With the name of a [`Right`] the question
/// must have a field `cluster: ClusterId`, which is what gets checked.
macro_rules! ops {
    (@needs Anyone) => { $crate::Needs::Anyone };
    (@needs SignedIn) => { $crate::Needs::SignedIn };
    (@needs Admin) => { $crate::Needs::Admin };
    (@needs $right:ident) => { $crate::Needs::On($crate::Right::$right) };
    (@cluster $this:ident Anyone) => {{ let _ = $this; None }};
    (@cluster $this:ident SignedIn) => {{ let _ = $this; None }};
    (@cluster $this:ident Admin) => {{ let _ = $this; None }};
    (@cluster $this:ident $right:ident) => { Some($this.cluster) };
    ($(
        $(#[$meta:meta])*
        $name:ident { $($(#[$field_meta:meta])* $field:ident: $type:ty),* $(,)? } -> $out:ty, $needs:ident;
    )*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, PartialEq, ::serde::Serialize, ::serde::Deserialize)]
            pub struct $name { $($(#[$field_meta])* pub $field: $type),* }

            impl $crate::Op for $name {
                type Out = $out;
                const NAME: &'static str = stringify!($name);
                const NEEDS: $crate::Needs = $crate::op::ops!(@needs $needs);
                fn cluster(&self) -> Option<$crate::ClusterId> {
                    let this = self;
                    $crate::op::ops!(@cluster this $needs)
                }
            }
        )*

        /// Answers every question of this area.
        pub trait Handler: $crate::Gate $(+ $crate::Handle<$name>)* {}
        impl<T: $crate::Gate $(+ $crate::Handle<$name>)*> Handler for T {}

        /// The names of this area's questions.
        pub const NAMES: &[&str] = &[$(stringify!($name)),*];

        pub(crate) fn has(name: &str) -> bool {
            NAMES.contains(&name)
        }

        pub(crate) fn as_read(name: &str, body: &str) -> Option<String> {
            match name {
                $(stringify!($name) => $crate::op::again::<$name>(body),)*
                _ => None,
            }
        }

        pub(crate) async fn dispatch<H: Handler>(
            handler: &H,
            who: &$crate::Caller,
            name: &str,
            body: &str,
        ) -> Result<String, $crate::ApiError> {
            match name {
                $(stringify!($name) => $crate::op::run::<$name, H>(handler, who, body).await,)*
                _ => Err($crate::ApiError::Invalid(format!("no such operation: {name}"))),
            }
        }
    };
}
pub(crate) use ops;
