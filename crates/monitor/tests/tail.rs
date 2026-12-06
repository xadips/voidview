//! Polling tail behavior for complete lines, rotation, truncation and read limits.
use std::fs;
use std::io::Write;
use std::path::Path;

use monitor::tail::{MAX_LINE, MAX_READ, Start, Tailer};
use tempfile::tempdir;

fn append(path: &Path, bytes: &[u8]) {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn poll(tailer: &mut Tailer) -> Vec<u8> {
    tailer.poll().unwrap().bytes
}

#[test]
fn a_tail_that_starts_at_the_end_skips_what_is_there() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"old line\n");
    let mut tailer = Tailer::new(&path, Start::End, None);
    assert!(poll(&mut tailer).is_empty());
    assert_eq!(tailer.offset(), Some(9));
    append(&path, b"new line\n");
    assert_eq!(poll(&mut tailer), b"new line\n");
    assert!(poll(&mut tailer).is_empty());
}

#[test]
fn a_line_is_handed_out_only_once_it_is_complete() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);

    append(&path, b"1.000 Inventory sync do");
    assert!(
        poll(&mut tailer).is_empty(),
        "the tail of a line is carried"
    );
    append(&path, b"ne\n2.000 next");
    assert_eq!(poll(&mut tailer), b"1.000 Inventory sync done\n");
    append(&path, b" line\n");
    assert_eq!(poll(&mut tailer), b"2.000 next line\n");
}

#[test]
fn a_replaced_log_restarts_from_the_beginning_and_forgets_the_carry() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);
    append(&path, b"half a li");
    assert!(poll(&mut tailer).is_empty());

    fs::rename(&path, dir.path().join("EE.prev.log")).unwrap();
    append(&path, b"new\n");
    let chunk = tailer.poll().unwrap();
    assert!(chunk.replaced);
    assert_eq!(
        chunk.bytes, b"new\n",
        "the old carry does not leak into the new file"
    );
}

#[test]
fn a_truncated_log_restarts_from_the_beginning() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"a long first session line\n");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);
    fs::write(&path, b"short\n").unwrap();
    let chunk = tailer.poll().unwrap();
    assert!(chunk.replaced);
    assert_eq!(chunk.bytes, b"short\n");
}

#[test]
fn growth_beyond_one_read_arrives_over_several_polls_without_loss() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);

    let line = b"1.000 Sys [Info]: padding padding padding padding padding padding\n";
    let count = (MAX_READ as usize * 2 + 4096) / line.len();
    let mut expected = 0;
    for _ in 0..count {
        append(&path, line);
        expected += line.len();
    }
    let mut received = 0;
    let mut polls = 0;
    loop {
        let bytes = poll(&mut tailer);
        if bytes.is_empty() {
            break;
        }
        assert!(
            bytes.len() as u64 <= MAX_READ + MAX_LINE as u64,
            "one poll reads at most MAX_READ new bytes, plus a carried line"
        );
        assert!(bytes.ends_with(b"\n"));
        received += bytes.len();
        polls += 1;
    }
    assert!(polls >= 3);
    assert_eq!(received, expected, "every byte arrives exactly once");
}

#[test]
fn an_overlong_line_is_dropped_whole() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);

    append(&path, &vec![b'x'; MAX_LINE + 10]);
    assert!(poll(&mut tailer).is_empty());
    append(&path, &vec![b'y'; MAX_LINE]);
    assert!(poll(&mut tailer).is_empty());
    append(&path, b"tail of the long line\nnext line\n");
    assert_eq!(
        poll(&mut tailer),
        b"next line\n",
        "nothing of the long line survives"
    );
}

#[test]
fn crlf_endings_are_kept_for_the_line_splitter() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    append(&path, b"");
    let mut tailer = Tailer::new(&path, Start::End, None);
    poll(&mut tailer);
    append(&path, b"a\r\nb\r\n");
    assert_eq!(poll(&mut tailer), b"a\r\nb\r\n");
}

#[test]
fn a_log_that_appears_after_attach_is_read_from_the_start_when_fresh() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    let mut tailer = Tailer::new(&path, Start::Beginning, Some(1_787_364_110));
    assert!(tailer.poll().is_err(), "no file yet");
    let header = "0.028 Sys [Diag]: Current time: x [UTC: Sat Aug 22 02:01:50 2026]\n";
    append(&path, header.as_bytes());
    append(&path, b"3.000 Sys [Info]: first line\n");
    let chunk = tailer.poll().unwrap();
    assert_eq!(chunk.bytes.len(), header.len() + 29);
}

#[test]
fn a_stale_log_larger_than_one_read_is_skipped_not_drained() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    let mut bytes = b"0.028 Sys [Diag]: Current time: x [UTC: Fri Aug 21 15:01:50 2026]\n".to_vec();
    let line = b"1.000 Sys [Info]: old old old old old old old old old old old old\n";
    while (bytes.len() as u64) < MAX_READ * 2 + 1000 {
        bytes.extend_from_slice(line);
    }
    fs::write(&path, &bytes).unwrap();
    let mut tailer = Tailer::new(&path, Start::Beginning, Some(1_787_364_110));
    assert!(poll(&mut tailer).is_empty());
    assert_eq!(
        tailer.offset(),
        Some(bytes.len() as u64),
        "past the whole stale file"
    );
    assert!(poll(&mut tailer).is_empty());

    append(&path, b"2.000 Sys [Info]: appended after the skip\n");
    assert_eq!(
        poll(&mut tailer),
        b"2.000 Sys [Info]: appended after the skip\n"
    );
}

#[test]
fn a_directory_is_not_a_log() {
    let dir = tempdir().unwrap();
    let mut tailer = Tailer::new(dir.path(), Start::End, None);
    assert!(tailer.poll().is_err());
}
