//! The other way: the text of an editor to bytes.

use crate::{Schemas, rules};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use prost_reflect::DynamicMessage;
use prost_reflect::prost::Message as _;
use relay_api::decode::{Format, Profile};
use relay_api::messages::{Draft, Encoding};

/// JSON as a message of `type_name`. The error names the field.
pub fn to_protobuf(schemas: &Schemas, type_name: &str, json: &str) -> Result<Vec<u8>, String> {
    let descriptor = schemas
        .message(type_name)
        .ok_or_else(|| format!("No schema declares the type {type_name}."))?;
    // An empty editor is the message with nothing set.
    let json = if json.trim().is_empty() { "{}" } else { json };
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let mut track = serde_path_to_error::Track::new();
    let tracked = serde_path_to_error::Deserializer::new(&mut deserializer, &mut track);
    let message = DynamicMessage::deserialize(descriptor, tracked).map_err(|error| {
        let path = track.path().to_string();
        match path.as_str() {
            "." => format!("{type_name}: {error}"),
            path => format!("Field {path}: {error}"),
        }
    })?;
    deserializer.end().map_err(|error| error.to_string())?;
    Ok(message.encode_to_vec())
}

fn hex(text: &str) -> Result<Vec<u8>, String> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let digit = |b: u8| (b as char).to_digit(16);
    let (pairs, rest) = digits.as_chunks::<2>();
    pairs
        .iter()
        .map(|[a, b]| Some((digit(*a)? * 16 + digit(*b)?) as u8))
        .collect::<Option<Vec<u8>>>()
        .filter(|_| rest.is_empty())
        .ok_or_else(|| "Enter pairs of hexadecimal digits.".into())
}

/// The bytes a draft would send.
pub fn draft(schemas: &Schemas, profiles: &[Profile], draft: &Draft) -> Result<Vec<u8>, String> {
    let body = draft.body.as_str();
    match &draft.encoding {
        Encoding::Text => Ok(body.as_bytes().to_vec()),
        Encoding::Hex => hex(body),
        Encoding::Base64 => STANDARD
            .decode(body.split_ascii_whitespace().collect::<String>())
            .map_err(|error| format!("This is not base64: {error}.")),
        Encoding::Protobuf { type_name } => to_protobuf(schemas, type_name, body),
        Encoding::Auto => {
            let found = rules::resolve(profiles, schemas, &draft.subject, &draft.headers);
            // Only an object can be meant as a message; anything else goes as typed.
            let object = body.trim_start().starts_with('{')
                && serde_json::from_str::<serde_json::Value>(body).is_ok();
            match &found.format {
                Format::Protobuf { type_name, .. } if object => {
                    to_protobuf(schemas, type_name, body)
                }
                _ => Ok(body.as_bytes().to_vec()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::tests::profile;
    use crate::schema::tests::shop;

    #[test]
    fn errors_name_the_field() {
        let error = |json| to_protobuf(&shop(), "shop.v1.Order", json).unwrap_err();
        let wrong = error(r#"{"lines":[{"sku":"a"},{"quantity":"many"}]}"#);
        assert!(wrong.starts_with("Field lines[1].quantity:"), "{wrong}");
        let unknown = error(r#"{"total":{"cents":1}}"#);
        assert!(
            unknown.contains("total") && unknown.contains("cents"),
            "{unknown}"
        );
        assert!(error("{} x").contains("trailing"));
        assert!(to_protobuf(&shop(), "shop.v1.Nothing", "{}").is_err());
    }

    #[test]
    fn a_draft_becomes_bytes_as_it_says() {
        let schemas = shop();
        let all = [profile()];
        let make = |subject: &str, body: &str, encoding| Draft {
            subject: subject.into(),
            body: body.into(),
            encoding,
            headers: Vec::new(),
        };
        let bytes = |d: Draft| draft(&schemas, &all, &d);
        let auto = |subject, body| bytes(make(subject, body, Encoding::Auto)).unwrap();
        assert_eq!(
            auto("rpc.Orders.web.Get", r#"{"orderId":"a"}"#),
            [0x0a, 1, b'a']
        );
        assert_eq!(auto("rpc.Orders.web.Get", "not json"), b"not json");
        assert_eq!(auto("elsewhere", "{}"), b"{}");
        assert_eq!(
            bytes(make("x", "0a 01 61", Encoding::Hex)).unwrap(),
            [0x0a, 1, b'a']
        );
        assert!(bytes(make("x", "0a0", Encoding::Hex)).is_err());
        assert_eq!(
            bytes(make("x", "CgFh", Encoding::Base64)).unwrap(),
            [0x0a, 1, b'a']
        );
    }
}
