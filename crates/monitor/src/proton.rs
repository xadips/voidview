//! Proton's opt-in debug stream. The decoder accepts complete Wine envelopes only.

use std::path::PathBuf;

use crate::tail::{Chunk, Start, TailError, Tailer};

/// A polling source of complete, newline-delimited records.
pub(crate) trait LineSource {
    fn poll(&mut self) -> Result<Chunk, TailError>;
}

impl LineSource for Tailer {
    fn poll(&mut self) -> Result<Chunk, TailError> {
        Tailer::poll(self)
    }
}

pub(crate) fn source(path: PathBuf, attached_unix: u64) -> Tailer {
    // Never replay an existing log when attaching. A file created later is subject to Tailer's
    // freshness checks, including after replacement or truncation.
    let start = if path.exists() {
        Start::End
    } else {
        Start::Beginning
    };
    Tailer::new(path, start, Some(attached_unix)).with_fresh_truncations()
}

/// Decode a single complete OutputDebugString record, rejecting truncated or malformed strings.
#[cfg(any(test, feature = "test-support"))]
pub fn decode(raw: &str) -> Option<String> {
    parse(raw).map(|record| record.text)
}

pub(crate) struct Record {
    pub text: String,
    pub wide: bool,
    pub thread: Option<(u32, u32)>,
}

pub(crate) fn parse(raw: &str) -> Option<Record> {
    let mut envelope = None;
    for channel in [
        "warn:seh:",
        "trace:seh:",
        "warn:debugstr:",
        "trace:debugstr:",
    ] {
        if let Some((prefix, rest)) = raw.split_once(channel) {
            // Wine's channel is preceded by a colon; do not accept it inside arbitrary text.
            if prefix.ends_with(':') {
                envelope = Some((prefix, rest));
                break;
            }
        }
    }
    let (prefix, rest) = envelope?;
    let mut fields = prefix.trim_end_matches(':').rsplit(':');
    let thread = fields
        .next()
        .and_then(|tid| u32::from_str_radix(tid, 16).ok())
        .zip(
            fields
                .next()
                .and_then(|pid| u32::from_str_radix(pid, 16).ok()),
        );
    let (wide, quoted) = if let Some(s) = rest.strip_prefix("OutputDebugStringA \"") {
        (false, s)
    } else {
        (true, rest.strip_prefix("OutputDebugStringW L\"")?)
    };
    let bytes = quoted.as_bytes();
    let mut units = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        i += 1;
        if c == b'"' {
            if !quoted[i..].trim().is_empty() {
                return None;
            }
            let text = if wide {
                String::from_utf16(&units).ok()?
            } else {
                String::from_utf8(units.into_iter().map(|c| c as u8).collect()).ok()?
            };
            return Some(Record { text, wide, thread });
        }
        if c == b'\\' {
            let escaped = *bytes.get(i)?;
            i += 1;
            let value = match escaped {
                b'n' => 10,
                b'r' => 13,
                b't' => 9,
                b'"' => 34,
                b'\\' => 92,
                b'x' => {
                    let digits = if wide { 4 } else { 2 };
                    let end = i + digits;
                    let value =
                        u16::from_str_radix(std::str::from_utf8(bytes.get(i..end)?).ok()?, 16)
                            .ok()?;
                    i = end;
                    value
                }
                // Wine's wide formatter uses a backslash followed by four hex digits.
                b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' if wide => {
                    let end = i + 3;
                    let value =
                        u16::from_str_radix(std::str::from_utf8(bytes.get(i - 1..end)?).ok()?, 16)
                            .ok()?;
                    i = end;
                    value
                }
                _ => return None,
            };
            units.push(value);
        } else if (32..127).contains(&c) {
            units.push(u16::from(c));
        } else {
            return None;
        }
    }
    None
}
