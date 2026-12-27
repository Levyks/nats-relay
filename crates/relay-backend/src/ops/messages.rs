use crate::ops::not_built;
use crate::{Backend, Result, Tap};
use relay_api::messages::*;
use relay_api::{ApiError, ClusterId};

not_built! {
    Publish
    Request
    EncodeDraft
    DraftList
    DraftSave
    DraftDelete
}

pub(crate) async fn listen(_: &Backend, _: ClusterId, _: Vec<String>, _: Tap) -> Result<()> {
    Err(ApiError::Unavailable("This is not built yet.".into()))
}
