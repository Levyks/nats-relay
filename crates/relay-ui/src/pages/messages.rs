use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn screen(_: Relay, _: ClusterId, _: String, _: Option<u64>) -> impl View {
    super::not_built("messages")
}
