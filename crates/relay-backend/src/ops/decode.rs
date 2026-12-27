use crate::ops::not_built;
use crate::{Backend, Result, Tap};
use relay_api::decode::*;
use relay_api::{ApiError, Caller, ClusterId};

not_built! {
    SchemaList
    SchemaSource
    SchemaAdd
    SchemaDelete
    TypeNames
    TypeExample
    ProfileList
    ProfileSave
    ProfileDelete
    SubjectResolve
    DecodeBytes
    CallList
    CallFrames
    CallImport
    CallsClear
}

pub(crate) async fn listen_calls(_: &Backend, _: &Caller, _: ClusterId, _: Tap) -> Result<()> {
    Err(ApiError::Unavailable("This is not built yet.".into()))
}
