//! What the app and its terminal process send each other: a length, a kind, then the content.

use serde_json::Value;
use std::io::{Error, Read, Write};

pub enum Frame {
    Message(Value),
    /// Text for or from a terminal. `sequence` counts all it ever printed, in UTF-16 units as the
    /// interface counts them, up to the end of this text.
    Text {
        id: String,
        sequence: u64,
        text: String,
    },
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        match self {
            Self::Message(value) => {
                body.push(0);
                // Writing to memory cannot fail.
                let _ = serde_json::to_writer(&mut body, value);
            }
            Self::Text { id, sequence, text } => {
                body.push(1);
                body.extend_from_slice(&(id.len() as u32).to_le_bytes());
                body.extend_from_slice(&sequence.to_le_bytes());
                body.extend_from_slice(id.as_bytes());
                body.extend_from_slice(text.as_bytes());
            }
        }
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.append(&mut body);
        frame
    }

    pub fn read(from: &mut impl Read) -> Result<Self, Error> {
        let mut length = [0; 4];
        from.read_exact(&mut length)?;
        let mut body = vec![0; u32::from_le_bytes(length) as usize];
        from.read_exact(&mut body)?;
        Self::decode(&body).ok_or_else(|| Error::other("unreadable frame"))
    }

    fn decode(body: &[u8]) -> Option<Self> {
        let (kind, rest) = body.split_first()?;
        if *kind == 0 {
            return Some(Self::Message(serde_json::from_slice(rest).ok()?));
        }
        let (length, rest) = rest.split_first_chunk::<4>()?;
        let (sequence, rest) = rest.split_first_chunk::<8>()?;
        let (id, text) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        Some(Self::Text {
            id: String::from_utf8(id.to_vec()).ok()?,
            sequence: u64::from_le_bytes(*sequence),
            text: String::from_utf8(text.to_vec()).ok()?,
        })
    }

    pub fn write(&self, to: &mut impl Write) -> Result<(), Error> {
        to.write_all(&self.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_it_writes() {
        let text = Frame::Text {
            id: "repo::/a b@@1".into(),
            sequence: 1 << 40,
            text: "中\x1b[0m".into(),
        };
        let mut bytes = text.encode();
        bytes.extend(Frame::Message(json!({ "op": "list" })).encode());
        let mut from = bytes.as_slice();
        assert!(
            matches!(Frame::read(&mut from), Ok(Frame::Text { sequence, .. }) if sequence == 1 << 40)
        );
        assert!(matches!(Frame::read(&mut from), Ok(Frame::Message(it)) if it["op"] == "list"));
        assert!(Frame::read(&mut from).is_err());
        assert!(Frame::read(&mut [2, 0, 0, 0, 1, 9].as_slice()).is_err());
    }
}
