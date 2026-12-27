use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn list(_: Relay, _: ClusterId) -> impl View {
    super::not_built("kv")
}

pub(crate) fn bucket(_: Relay, _: ClusterId, _: String, _: Option<String>) -> impl View {
    super::not_built("kv")
}
