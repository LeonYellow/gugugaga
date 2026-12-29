//! Values JSON cannot write travel as `{ "$": kind, "v": value }`; see `gugugaga/host/src/wire.ts`.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};

pub fn undefined() -> Value {
    json!({ "$": "undefined" })
}

fn is_undefined(value: &Value) -> bool {
    value.get("$").is_some_and(|kind| kind == "undefined")
}

/// Leaves out `undefined`, as JSON does, and unwraps what has a plain equivalent.
pub fn decode(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(decode).collect(),
        Value::Object(fields) => match fields.get("$").and_then(Value::as_str) {
            None => Value::Object(decode_fields(fields)),
            Some("undefined" | "number") => Value::Null,
            Some("object") => match fields.into_iter().find(|(name, _)| name == "v") {
                Some((_, Value::Object(inner))) => Value::Object(decode_fields(inner)),
                _ => Value::Null,
            },
            Some("date" | "bigint") => fields["v"].clone(),
            Some("set") => decode(fields["v"].clone()),
            Some(_) => Value::Object(fields),
        },
        plain => plain,
    }
}

fn decode_fields(fields: Map<String, Value>) -> Map<String, Value> {
    fields
        .into_iter()
        .filter(|(_, value)| !is_undefined(value))
        .map(|(name, value)| (name, decode(value)))
        .collect()
}

pub fn bytes(bytes: &[u8]) -> Value {
    json!({ "$": "bytes", "v": STANDARD.encode(bytes) })
}

/// The content of a `Uint8Array` or `ArrayBuffer` argument.
pub fn as_bytes(value: &Value) -> Option<Vec<u8>> {
    matches!(value["$"].as_str()?, "bytes" | "buffer")
        .then(|| STANDARD.decode(value["v"].as_str()?).ok())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_undefined() {
        let sent = json!([{ "$": "undefined" }, { "a": { "$": "undefined" }, "b": [1, { "$": "undefined" }] }]);
        assert_eq!(decode(sent), json!([null, { "b": [1, null] }]));
    }

    #[test]
    fn keeps_objects_with_a_dollar_field() {
        let sent = json!({ "$": "object", "v": { "$": "x", "gone": { "$": "undefined" } } });
        assert_eq!(decode(sent), json!({ "$": "x" }));
    }

    #[test]
    fn carries_bytes() {
        assert_eq!(as_bytes(&bytes(&[0, 159, 255])), Some(vec![0, 159, 255]));
        assert_eq!(as_bytes(&json!("text")), None);
    }
}
