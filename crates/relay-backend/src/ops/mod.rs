//! The answers, one file or folder for each area of `relay_api`.

pub(crate) mod access;
pub(crate) mod clusters;
pub(crate) mod decode;
pub(crate) mod jetstream;
pub(crate) mod kv;
pub(crate) mod messages;
pub(crate) mod monitor;
#[cfg(test)]
mod tests_access;

/// Holds the place of answers that are not written yet.
macro_rules! not_built {
    ($($name:ident)*) => {
        $(impl relay_api::Handle<$name> for crate::Backend {
            async fn handle(
                &self,
                _: &relay_api::Caller,
                _: $name,
            ) -> crate::Result<<$name as relay_api::Op>::Out> {
                Err(relay_api::ApiError::Unavailable(
                    concat!(stringify!($name), " is not built yet.").into(),
                ))
            }
        })*
    };
}
pub(crate) use not_built;
