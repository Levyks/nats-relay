use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn list(_: Relay, _: ClusterId) -> impl View {
    super::not_built("servers")
}

pub(crate) fn detail(_: Relay, _: ClusterId, _: String) -> impl View {
    super::not_built("servers")
}
