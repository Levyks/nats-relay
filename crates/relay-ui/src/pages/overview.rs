use crate::Relay;
use relay_api::ClusterId;
use sagui::prelude::*;

pub(crate) fn screen(_: Relay, _: ClusterId) -> impl View {
    super::not_built("overview")
}
