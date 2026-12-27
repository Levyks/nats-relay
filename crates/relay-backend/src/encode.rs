//! How the body of a draft becomes bytes.

use crate::{Backend, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use relay_api::messages::{Draft, Encoding};
use relay_api::{ApiError, ClusterId};

/// `Auto` with a mapped type and `Protobuf` are filled in by the decode slice.
pub(crate) async fn encode_draft(
    _backend: &Backend,
    _cluster: ClusterId,
    draft: &Draft,
) -> Result<Vec<u8>> {
    let packed = || -> String { draft.body.split_whitespace().collect() };
    match &draft.encoding {
        Encoding::Auto | Encoding::Text => Ok(draft.body.as_bytes().to_vec()),
        Encoding::Hex => hex(&packed()),
        Encoding::Base64 => STANDARD
            .decode(packed())
            .map_err(|error| ApiError::Invalid(format!("This is not base64: {error}."))),
        Encoding::Protobuf { .. } => Err(ApiError::Unavailable(
            "Encoding as Protobuf is not built yet.".into(),
        )),
    }
}

fn hex(digits: &str) -> Result<Vec<u8>> {
    let digit = |c: u8| {
        (c as char)
            .to_digit(16)
            .map(|d| d as u8)
            .ok_or_else(|| ApiError::Invalid("Hex takes the digits 0 to 9 and a to f.".into()))
    };
    if !digits.len().is_multiple_of(2) {
        return Err(ApiError::Invalid(
            "Hex takes two digits for each byte.".into(),
        ));
    }
    digits
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::backend;

    async fn encode(encoding: Encoding, body: &str) -> Result<Vec<u8>> {
        let (backend, _dir) = backend().await;
        let draft = Draft {
            body: body.into(),
            encoding,
            ..Draft::default()
        };
        encode_draft(&backend, ClusterId(1), &draft).await
    }

    #[tokio::test]
    async fn every_encoding_makes_its_bytes() {
        let json = "{\"a\": 1}";
        assert_eq!(encode(Encoding::Auto, json).await.unwrap(), json.as_bytes());
        assert_eq!(
            encode(Encoding::Text, " é\n").await.unwrap(),
            " é\n".as_bytes()
        );
        assert_eq!(
            encode(Encoding::Hex, "00 fF\n10").await.unwrap(),
            [0, 255, 16]
        );
        assert_eq!(
            encode(Encoding::Base64, "AP8K\n").await.unwrap(),
            [0, 255, 10]
        );
        for (encoding, body) in [
            (Encoding::Hex, "0"),
            (Encoding::Hex, "zz"),
            (Encoding::Hex, "é"),
            (Encoding::Base64, "not base64!"),
        ] {
            let error = encode(encoding, body).await.unwrap_err();
            assert!(matches!(error, ApiError::Invalid(_)), "{body}: {error}");
        }
        let protobuf = Encoding::Protobuf {
            type_name: "shop.v1.Orders".into(),
        };
        assert!(matches!(
            encode(protobuf, "{}").await,
            Err(ApiError::Unavailable(_))
        ));
    }
}
