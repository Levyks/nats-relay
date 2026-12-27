//! The bytes that a draft sends.

use crate::{Backend, Result};
use relay_api::messages::Draft;
use relay_api::{ApiError, ClusterId};

pub(crate) async fn encode_draft(
    backend: &Backend,
    cluster: ClusterId,
    draft: &Draft,
) -> Result<Vec<u8>> {
    let compiled = backend.compiled(cluster).await?;
    relay_decode::encode::draft(&compiled.schemas, &compiled.profiles, draft)
        .map_err(ApiError::Invalid)
}
