//! Poll EE.log from an offset and yield complete lines. Rotation and path changes are checked
//! against monitor attachment time so earlier sessions are not replayed.
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::discovery::log_identity;
use crate::lines::rotation_keep_from;

/// The most one poll reads. A burst larger than this arrives over several polls; a stale file
/// larger than this is skipped, not drained.
pub const MAX_READ: u64 = 1024 * 1024;

/// A line longer than this is not a log line; the rest of it is discarded instead of buffered.
pub const MAX_LINE: usize = 64 * 1024;

/// Where a tail begins when it first looks at its file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Start {
    /// At the end: the file already holds what happened before the monitor attached.
    End,
    /// At the beginning, judged for freshness: the file is new, or replaces what was followed.
    Beginning,
}

/// What one poll returned.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Chunk {
    /// Complete lines, each ending in a newline.
    pub bytes: Vec<u8>,
    /// The file is not the one the previous poll read: what was followed before is over.
    pub replaced: bool,
}

/// Why a poll failed. The tail stays where it was and tries again on the next poll.
#[derive(Debug)]
pub struct TailError(pub io::Error);

#[derive(Debug)]
pub struct Tailer {
    path: PathBuf,
    start: Start,
    /// Unix seconds the monitor attached to the game, the anchor of the freshness floor.
    attached_since: Option<u64>,
    fresh_truncations: bool,
    position: Option<Position>,
    /// The unterminated end of the last read.
    carry: Vec<u8>,
    /// The line being read is too long; drop bytes until its end.
    discarding: bool,
}

#[derive(Debug)]
struct Position {
    identity: String,
    offset: u64,
}

impl Tailer {
    pub fn new(path: impl Into<PathBuf>, start: Start, attached_since: Option<u64>) -> Self {
        Self {
            path: path.into(),
            start,
            attached_since,
            fresh_truncations: false,
            position: None,
            carry: Vec::new(),
            discarding: false,
        }
    }

    /// A Proton log is overwritten in place at launch, even when its inode is old.
    pub(crate) fn with_fresh_truncations(mut self) -> Self {
        self.fresh_truncations = true;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The offset of the next byte to read, once the file has been looked at.
    #[cfg(any(test, feature = "test-support"))]
    pub fn offset(&self) -> Option<u64> {
        self.position.as_ref().map(|position| position.offset)
    }

    pub fn identity(&self) -> Option<&str> {
        self.position
            .as_ref()
            .map(|position| position.identity.as_str())
    }

    /// Drop pending bytes from the current file generation without adopting a replacement.
    pub(crate) fn discard_pending(&mut self) {
        self.carry.clear();
        self.discarding = false;
        let Ok(metadata) = fs::metadata(&self.path) else {
            self.position = None;
            self.start = Start::End;
            return;
        };
        if let Some(position) = &mut self.position {
            if position.identity == log_identity(&self.path, &metadata) {
                position.offset = metadata.len();
                if metadata.len() > 0 {
                    self.discarding = fs::File::open(&self.path)
                        .and_then(|mut file| {
                            file.seek(SeekFrom::Start(metadata.len() - 1))?;
                            let mut last = [0];
                            file.read_exact(&mut last)?;
                            Ok(last[0] != b'\n')
                        })
                        .unwrap_or(true);
                }
            }
        } else {
            self.start = Start::End;
        }
    }

    /// Reads what was appended since the last poll.
    pub fn poll(&mut self) -> Result<Chunk, TailError> {
        let metadata = fs::metadata(&self.path).map_err(TailError)?;
        if !metadata.is_file() {
            return Err(TailError(io::Error::other("not a file")));
        }
        let identity = log_identity(&self.path, &metadata);
        let len = metadata.len();
        let mut replaced = false;
        let truncated = self
            .position
            .as_ref()
            .is_some_and(|position| position.identity == identity && len < position.offset);
        let offset = match &self.position {
            None => match self.start {
                Start::End => {
                    self.position = Some(Position {
                        identity,
                        offset: len,
                    });
                    return Ok(Chunk::default());
                }
                Start::Beginning => 0,
            },
            Some(position) if position.identity != identity || len < position.offset => {
                tracing::info!("log was replaced or truncated");
                replaced = true;
                0
            }
            Some(position) => position.offset,
        };
        if replaced {
            self.carry.clear();
            self.discarding = false;
        }
        if len == offset {
            self.position = Some(Position { identity, offset });
            return Ok(Chunk {
                bytes: Vec::new(),
                replaced,
            });
        }

        let mut file = fs::File::open(&self.path).map_err(TailError)?;
        file.seek(SeekFrom::Start(offset)).map_err(TailError)?;
        let mut read = Vec::new();
        file.take((len - offset).min(MAX_READ))
            .read_to_end(&mut read)
            .map_err(TailError)?;
        let mut next_offset = offset + read.len() as u64;
        if offset == 0 && !(truncated && self.fresh_truncations) {
            let created = metadata
                .created()
                .ok()
                .and_then(|created| created.duration_since(UNIX_EPOCH).ok())
                .map(|since| since.as_secs());
            match rotation_keep_from(&read, created, self.attached_since) {
                Some(0) => {}
                Some(keep) => {
                    tracing::warn!(
                        skipped = keep,
                        "log changed under the game; skipping lines from before this session"
                    );
                    read.drain(..keep);
                }
                None => {
                    tracing::warn!(
                        bytes = read.len(),
                        "log is from an earlier session; skipping it"
                    );
                    read.clear();
                    // Past this read, not just up to it: a stale file larger than the read cap
                    // would otherwise hand over its remainder one chunk at a time.
                    next_offset = len;
                }
            }
        }
        self.position = Some(Position {
            identity,
            offset: next_offset,
        });
        Ok(Chunk {
            bytes: self.complete_lines(&read),
            replaced,
        })
    }

    /// Joins `read` to the unterminated end of the previous one and returns what ends in a
    /// newline, keeping the rest.
    fn complete_lines(&mut self, read: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = read;
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            let (line, tail) = rest.split_at(end + 1);
            if self.discarding {
                self.discarding = false;
            } else if self.carry.len() + line.len() > MAX_LINE {
                self.carry.clear();
            } else {
                out.append(&mut self.carry);
                out.extend_from_slice(line);
            }
            self.carry.clear();
            rest = tail;
        }
        if !self.discarding {
            if self.carry.len() + rest.len() > MAX_LINE {
                self.carry.clear();
                self.discarding = true;
            } else {
                self.carry.extend_from_slice(rest);
            }
        }
        out
    }
}

/// The last `limit` bytes of a file, for one-shot state recovery. Any failure reads as "no
/// tail": the caller learns nothing, which is where it started.
pub fn read_tail(path: &Path, limit: u64) -> Vec<u8> {
    let Ok(metadata) = fs::metadata(path) else {
        return Vec::new();
    };
    let len = metadata.len();
    let start = len.saturating_sub(limit);
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.take(len - start).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    // A tail starts mid-line unless it starts the file.
    if start > 0 {
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(end) => {
                bytes.drain(..=end);
            }
            None => bytes.clear(),
        }
    }
    bytes
}
