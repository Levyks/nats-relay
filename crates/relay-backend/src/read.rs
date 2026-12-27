//! Reads the body of a message by the schemas and profiles of its cluster. Every
//! area that shows a body goes through here.

use crate::Backend;
use relay_api::ClusterId;
use relay_api::messages::Payload;
use relay_decode::payload;

/// Quick enough for every row of a live list: nothing is read from the database
/// once the cluster's rules are compiled.
pub(crate) async fn read_payload(
    backend: &Backend,
    cluster: ClusterId,
    subject: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Payload {
    // Without its rules a body is still shown, read by its bytes.
    let compiled = backend.compiled(cluster).await.unwrap_or_default();
    payload::read_message(
        &compiled.schemas,
        &compiled.profiles,
        subject,
        headers,
        body,
    )
}

/// One line of a body, and its format or type.
pub(crate) fn preview(payload: &Payload) -> (String, String) {
    payload::preview(payload)
}
