use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn list(_: Relay) -> impl View {
    super::not_built("clusters")
}

pub(crate) fn settings(_: Relay, _: Option<ClusterId>) -> impl View {
    super::not_built("clusters")
}
