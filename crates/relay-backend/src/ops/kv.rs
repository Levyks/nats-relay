use crate::ops::not_built;
use crate::{Backend, Result, Tap};
use relay_api::kv::*;
use relay_api::{ApiError, ClusterId};

not_built! {
    BucketList
    BucketGet
    BucketCreate
    BucketUpdate
    BucketDelete
    KeyList
    KeyHistory
    KeyPut
    KeyDelete
    KeyPurge
}

pub(crate) async fn listen(_: &Backend, _: ClusterId, _: String, _: String, _: Tap) -> Result<()> {
    Err(ApiError::Unavailable("This is not built yet.".into()))
}
