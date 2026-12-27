use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn list(_: Relay, _: ClusterId) -> impl View {
    super::not_built("consumers")
}

pub(crate) fn detail(_: Relay, _: ClusterId, _: String, _: String) -> impl View {
    super::not_built("consumers")
}
