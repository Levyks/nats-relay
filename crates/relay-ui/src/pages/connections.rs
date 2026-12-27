use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn list(_: Relay, _: ClusterId) -> impl View {
    super::not_built("connections")
}

pub(crate) fn detail(_: Relay, _: ClusterId, _: String, _: u64) -> impl View {
    super::not_built("connections")
}
