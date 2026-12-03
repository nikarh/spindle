//! Varlink's wire format: every message is a JSON object followed by a NUL byte.

use std::io::{self, BufRead, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The largest call a service accepts.
pub const MAX_CALL: usize = 64 * 1024;
/// The largest reply a client accepts (smartctl's output is the largest: some hundred kilobytes).
pub const MAX_REPLY: usize = 32 * 1024 * 1024;

/// A call: `{"method": "io.example.Interface.Method", "parameters": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub method: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub parameters: Map<String, Value>,
    /// No reply is wanted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oneway: bool,
    /// Several replies are wanted: not supported here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The connection is to switch protocols: not supported here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upgrade: bool,
}

/// A reply: its parameters, or an error (`interface.Name`) with the error's parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub parameters: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continues: bool,
}

impl Reply {
    pub fn ok(parameters: impl Serialize) -> Self {
        Self {
            parameters: object(parameters),
            error: None,
            continues: false,
        }
    }

    pub fn error(name: &str, parameters: impl Serialize) -> Self {
        Self {
            parameters: object(parameters),
            error: Some(name.to_owned()),
            continues: false,
        }
    }
}

/// A value as a JSON object (anything else as an empty one).
fn object(value: impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

// The errors of `org.varlink.service`, which every service has.
pub const INTERFACE_NOT_FOUND: &str = "org.varlink.service.InterfaceNotFound";
pub const METHOD_NOT_FOUND: &str = "org.varlink.service.MethodNotFound";
pub const METHOD_NOT_IMPLEMENTED: &str = "org.varlink.service.MethodNotImplemented";
pub const INVALID_PARAMETER: &str = "org.varlink.service.InvalidParameter";

/// Reads one message of at most `max` bytes. `None`: the other end closed the connection between messages.
pub fn read_message(reader: &mut impl BufRead, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    reader.take(limit).read_until(0, &mut buf)?;
    match buf.pop() {
        Some(0) => Ok(Some(buf)),
        None => Ok(None),
        Some(_) if buf.len() >= max => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a message longer than {max} bytes"),
        )),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the connection closed within a message",
        )),
    }
}

/// Writes one message.
pub fn write_message(writer: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    bytes.push(0);
    writer.write_all(&bytes)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_nul_terminated() {
        let mut out = Vec::new();
        write_message(&mut out, &Reply::ok(serde_json::json!({"a": 1}))).unwrap();
        write_message(&mut out, &Reply::error("x.Y", serde_json::json!({}))).unwrap();
        assert_eq!(out.split(|b| *b == 0).count(), 3);
        let mut reader = io::BufReader::new(out.as_slice());
        let first: Reply =
            serde_json::from_slice(&read_message(&mut reader, 1024).unwrap().unwrap()).unwrap();
        assert_eq!(first.parameters.get("a"), Some(&Value::from(1)));
        let second: Reply =
            serde_json::from_slice(&read_message(&mut reader, 1024).unwrap().unwrap()).unwrap();
        assert_eq!(second.error.as_deref(), Some("x.Y"));
        assert!(read_message(&mut reader, 1024).unwrap().is_none());
    }

    #[test]
    fn oversized_and_truncated_messages_fail() {
        let long = [b'x'; 100];
        let mut reader = io::BufReader::new(&long[..]);
        assert_eq!(
            read_message(&mut reader, 10).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut reader = io::BufReader::new(&b"{\"method\":"[..]);
        assert_eq!(
            read_message(&mut reader, 100).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn calls_are_strict() {
        let call: Call =
            serde_json::from_str(r#"{"method":"a.B.C","parameters":{"x":1}}"#).unwrap();
        assert_eq!(call.method, "a.B.C");
        assert!(!call.oneway);
        assert!(serde_json::from_str::<Call>(r#"{"method":"a.B.C","bogus":1}"#).is_err());
    }
}
