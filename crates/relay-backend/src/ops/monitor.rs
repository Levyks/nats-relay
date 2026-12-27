use crate::ops::not_built;
use crate::{Backend, Result, Tap};
use relay_api::monitor::*;
use relay_api::{ApiError, ClusterId};

not_built! {
    OverviewGet
    RateHistory
    ServerList
    ServerRaw
    ConnectionList
    ConnectionGet
    ReachOf
    SubjectTree
    EventPage
}

pub(crate) async fn listen_rates(_: &Backend, _: ClusterId, _: Tap) -> Result<()> {
    Err(ApiError::Unavailable("This is not built yet.".into()))
}

pub(crate) async fn listen_events(_: &Backend, _: ClusterId, _: Tap) -> Result<()> {
    Err(ApiError::Unavailable("This is not built yet.".into()))
}
