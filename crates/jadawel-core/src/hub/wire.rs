// SPDX-License-Identifier: MPL-2.0
//! The flat, bounded JSON subset used by the desktop Hub v1 protocol.
#![forbid(unsafe_code)]
use serde::Deserialize;
use std::io::{self, Read, Write};

#[derive(Clone, Copy)]
pub enum Mode {
    Select,
    Request,
    Recent,
}

impl Mode {
    /// Arguments after the program name. No other combination is private.
    pub fn from_args(args: &[std::ffi::OsString]) -> Option<Self> {
        let [flag] = args else { return None };
        match flag.to_str()? {
            "--hub-select" => Some(Self::Select),
            "--hub-request" => Some(Self::Request),
            "--hub-recent" => Some(Self::Recent),
            _ => None,
        }
    }
}

// Decode directly into a struct: Serde rejects duplicate keys (even escaped
// spellings) before any field can be overwritten. An absent field is distinct
// from an explicit null, which is never part of the v1 protocol.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    v: u64,
    request_id: String,
    scope_handle: String,
    expires: u64,
    #[serde(default, deserialize_with = "present")]
    target_app: Option<String>,
    #[serde(default, deserialize_with = "present")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "present")]
    change_seq: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    reference: Option<String>,
    #[serde(default, deserialize_with = "present")]
    bookmark: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

// One canonical spelling per replay key.
pub(super) fn uuid(text: &str) -> bool {
    text.len() == 36
        && text != "00000000-0000-0000-0000-000000000000"
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn reference(text: &str) -> Option<()> {
    let mut parts = text.strip_prefix("maktab://open/")?.split('/');
    (matches!(parts.next()?, "us" | "eu" | "me-ksa")
        && uuid(parts.next()?)
        && uuid(parts.next()?)
        && parts.next().is_none())
    .then_some(())
}

pub enum Action {
    Status,
    Wake(u64),
    OpenRef(String),
    Recent(String),
}

/// Valid syntax confers no authority over a document or local grant.
pub struct Request {
    id: String,
    pub expires: u64,
    pub handle: String,
    pub action: Action,
}

pub enum Outcome {
    Accepted(Option<u32>),
    Rejected,
    Busy,
}

impl Request {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Selection has empty stdin. The two other modes have exactly one frame.
    pub fn read(mode: Mode, mut input: impl Read) -> Option<Self> {
        let mut prefix = [0; 4];
        input.read_exact(&mut prefix).ok()?;
        let len = u32::from_be_bytes(prefix) as usize;
        if !(1..=65536).contains(&len) {
            return None;
        }
        let mut body = vec![0; len];
        input.read_exact(&mut body).ok()?;
        if input.read(&mut [0]).ok()? != 0 {
            return None;
        }
        // Serde structs also admit positional sequences. Only objects are valid here.
        if !body.trim_ascii_start().starts_with(b"{") {
            return None;
        }
        let frame: Frame = serde_json::from_slice(&body).ok()?;
        if frame.v != 1 || !uuid(&frame.request_id) || !uuid(&frame.scope_handle) {
            return None;
        }
        let action = match (
            mode,
            frame.target_app.as_deref(),
            frame.kind.as_deref(),
            frame.change_seq,
            frame.reference,
            frame.bookmark,
        ) {
            (Mode::Recent, None, None, None, None, Some(book)) if uuid(&book) => {
                Action::Recent(book)
            }
            (Mode::Request, Some("jadawel"), Some("Status"), None, None, None) => Action::Status,
            (Mode::Request, Some("jadawel"), Some("Wake"), Some(seq), None, None) => {
                Action::Wake(seq)
            }
            (Mode::Request, Some("jadawel"), Some("OpenRef"), None, Some(url), None) => {
                reference(&url)?;
                Action::OpenRef(url)
            }
            _ => return None,
        };
        Some(Self {
            id: frame.request_id,
            expires: frame.expires,
            handle: frame.scope_handle,
            action,
        })
    }

    pub fn write_reply(&self, mut output: impl Write, outcome: &Outcome) -> io::Result<()> {
        let (result, count) = match outcome {
            Outcome::Accepted(n) => ("Accepted", *n),
            Outcome::Rejected => ("Rejected", None),
            Outcome::Busy => ("Busy", None),
        };
        let extra = count
            .map(|n| format!(r#","pending_count":{n}"#))
            .unwrap_or_default();
        // id is private and can only contain canonical UUID characters.
        let body = format!(
            r#"{{"v":1,"request_id":"{}","result":"{result}"{extra}}}"#,
            self.id
        );
        output.write_all(&(body.len() as u32).to_be_bytes())?;
        output.write_all(body.as_bytes())?;
        output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reply_shape_and_correlation() {
        let request = Request {
            id: "11111111-1111-1111-1111-111111111111".into(),
            expires: 100,
            handle: "22222222-2222-2222-2222-222222222222".into(),
            action: Action::Status,
        };
        for (outcome, tail) in [
            (
                Outcome::Accepted(Some(3)),
                r#""Accepted","pending_count":3"#,
            ),
            (Outcome::Accepted(None), r#""Accepted""#),
            (Outcome::Busy, r#""Busy""#),
            (Outcome::Rejected, r#""Rejected""#),
        ] {
            let mut frame = Vec::new();
            request.write_reply(&mut frame, &outcome).unwrap();
            let expected = format!(
                r#"{{"v":1,"request_id":"{}","result":{tail}}}"#,
                request.id()
            );
            assert_eq!(frame[..4], (expected.len() as u32).to_be_bytes());
            assert_eq!(&frame[4..], expected.as_bytes());
        }
    }
}
