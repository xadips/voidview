//! Reading from the terminal: a password with echo off, and a yes/no question.
//!
//! The password goes into a [`Zeroizing`] buffer and nowhere else: it is never printed, never
//! logged and never an argument.

use std::io::{self, BufRead, IsTerminal, Read as _, Write};

use zeroize::Zeroizing;

#[cfg(unix)]
const END_OF_TEXT: u8 = 0x03;
#[cfg(unix)]
const END_OF_TRANSMISSION: u8 = 0x04;
#[cfg(unix)]
const BACKSPACE: u8 = 0x08;
#[cfg(unix)]
const DELETE: u8 = 0x7f;
/// More than any password; stops a paste of a file from growing the buffer without bound.
const MAX_PASSWORD_BYTES: usize = 1024;

/// What one typed byte did to the line being edited.
#[cfg(unix)]
#[derive(Debug, Eq, PartialEq)]
pub enum Feed {
    More,
    Done,
    /// Ctrl-C, or Ctrl-D on an empty line.
    Cancelled,
}

/// Edits a line byte by byte the way a raw-mode prompt must, since the terminal is not doing it.
#[cfg(unix)]
#[derive(Default)]
pub struct LineEdit {
    bytes: Zeroizing<Vec<u8>>,
}

#[cfg(unix)]
impl LineEdit {
    pub fn feed(&mut self, byte: u8) -> Feed {
        match byte {
            b'\n' | b'\r' => Feed::Done,
            END_OF_TEXT => Feed::Cancelled,
            END_OF_TRANSMISSION if self.bytes.is_empty() => Feed::Cancelled,
            END_OF_TRANSMISSION => Feed::More,
            BACKSPACE | DELETE => {
                // One character, not one byte: drop continuation bytes with their lead.
                while let Some(last) = self.bytes.pop() {
                    if last & 0b1100_0000 != 0b1000_0000 {
                        break;
                    }
                }
                Feed::More
            }
            byte if byte < b' ' => Feed::More,
            byte => {
                if self.bytes.len() < MAX_PASSWORD_BYTES {
                    self.bytes.push(byte);
                }
                Feed::More
            }
        }
    }

    pub fn finish(self) -> Result<Zeroizing<String>, String> {
        std::str::from_utf8(&self.bytes)
            .map(|text| Zeroizing::new(text.to_owned()))
            .map_err(|_| "the password is not valid UTF-8".to_owned())
    }
}

/// One line with the trailing newline removed, bounded at [`MAX_PASSWORD_BYTES`].
fn read_line(reader: &mut impl BufRead) -> Result<Zeroizing<String>, String> {
    let mut bytes = Zeroizing::new(Vec::new());
    // Allow up to two line-ending bytes (`\r\n`) on top of a max-length input, plus one byte
    // past the cap to detect an oversized line without reading unbounded input.
    reader
        .by_ref()
        .take(MAX_PASSWORD_BYTES as u64 + 2)
        .read_until(b'\n', &mut bytes)
        .map_err(|error| format!("cannot read stdin: {error}"))?;
    while bytes
        .last()
        .is_some_and(|&byte| byte == b'\n' || byte == b'\r')
    {
        bytes.pop();
    }
    if bytes.len() > MAX_PASSWORD_BYTES {
        return Err(format!(
            "password too long (maximum {MAX_PASSWORD_BYTES} bytes)"
        ));
    }
    std::str::from_utf8(&bytes)
        .map(|text| Zeroizing::new(text.to_owned()))
        .map_err(|_| "the password is not valid UTF-8".to_owned())
}

/// The password, from the terminal with echo off, or from a pipe's first line.
pub fn read_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return read_line(&mut stdin.lock());
    }
    interactive_password(prompt)
}

#[cfg(unix)]
fn interactive_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    use std::io::Read as _;

    use rustix::termios::{self, LocalModes, OptionalActions, SpecialCodeIndex};

    /// Puts the terminal back as it was, whatever ends the read.
    struct Restore(termios::Termios);

    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = termios::tcsetattr(rustix::stdio::stdin(), OptionalActions::Flush, &self.0);
        }
    }

    let original = termios::tcgetattr(rustix::stdio::stdin())
        .map_err(|error| format!("cannot read the terminal settings: {error}"))?;
    let mut raw = original.clone();
    raw.local_modes
        .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG);
    raw.special_codes[SpecialCodeIndex::VMIN] = 1;
    raw.special_codes[SpecialCodeIndex::VTIME] = 0;
    termios::tcsetattr(rustix::stdio::stdin(), OptionalActions::Flush, &raw)
        .map_err(|error| format!("cannot turn off echo: {error}"))?;
    let _restore = Restore(original);

    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let mut line = LineEdit::default();
    let mut byte = [0_u8; 1];
    let mut stdin = io::stdin().lock();
    let result = loop {
        match stdin.read(&mut byte) {
            Ok(0) => break Err("stdin closed before the password was entered".to_owned()),
            Ok(_) => match line.feed(byte[0]) {
                Feed::More => {}
                Feed::Done => break Ok(()),
                Feed::Cancelled => break Err("cancelled".to_owned()),
            },
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => break Err(format!("cannot read the password: {error}")),
        }
    };
    eprintln!();
    result?;
    line.finish()
}

#[cfg(not(unix))]
fn interactive_password(_prompt: &str) -> Result<Zeroizing<String>, String> {
    Err("hiding typed input is not supported on this platform; pipe the password on stdin".into())
}

/// Asks `question` and returns true only for `y` or `yes` (any case). EOF is no.
#[cfg(feature = "live-checks")]
pub fn confirm(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = io::stdout().flush();
    let Ok(answer) = read_line(&mut io::stdin().lock()) else {
        return false;
    };
    is_yes(&answer)
}

#[cfg(feature = "live-checks")]
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn type_in(input: &[u8]) -> (Feed, Result<Zeroizing<String>, String>) {
        let mut edit = LineEdit::default();
        let mut last = Feed::More;
        for byte in input {
            last = edit.feed(*byte);
            if last != Feed::More {
                break;
            }
        }
        (last, edit.finish())
    }

    #[cfg(unix)]
    #[test]
    fn a_line_ends_at_enter_and_backspace_removes_characters() {
        let (feed, line) = type_in(b"hunter3\x7f2\n");
        assert_eq!(feed, Feed::Done);
        assert_eq!(&**line.as_ref().unwrap(), "hunter2");
        let (_, line) = type_in(b"ab\x08\x08\x08c\r");
        assert_eq!(&**line.as_ref().unwrap(), "c");
    }

    #[cfg(unix)]
    #[test]
    fn backspace_removes_a_whole_multibyte_character() {
        let (_, line) = type_in("pä\u{7f}x\n".as_bytes());
        assert_eq!(&**line.as_ref().unwrap(), "px");
    }

    #[cfg(unix)]
    #[test]
    fn ctrl_c_cancels_and_ctrl_d_cancels_only_an_empty_line() {
        assert_eq!(type_in(b"abc\x03").0, Feed::Cancelled);
        assert_eq!(type_in(b"\x04").0, Feed::Cancelled);
        let (feed, line) = type_in(b"ab\x04c\n");
        assert_eq!(feed, Feed::Done);
        assert_eq!(&**line.as_ref().unwrap(), "abc");
    }

    #[cfg(unix)]
    #[test]
    fn control_characters_are_ignored_and_the_length_is_bounded() {
        let (_, line) = type_in(b"a\x1b[Ab\n");
        assert_eq!(&**line.as_ref().unwrap(), "a[Ab");
        let long = vec![b'x'; MAX_PASSWORD_BYTES * 2];
        let mut edit = LineEdit::default();
        for byte in &long {
            edit.feed(*byte);
        }
        assert_eq!(edit.finish().unwrap().len(), MAX_PASSWORD_BYTES);
    }

    #[test]
    fn a_piped_password_is_the_first_line() {
        let mut input = io::Cursor::new(b"s3cret\r\nsecond\n".to_vec());
        assert_eq!(&**read_line(&mut input).unwrap(), "s3cret");
        let mut empty = io::Cursor::new(Vec::new());
        assert_eq!(&**read_line(&mut empty).unwrap(), "");
    }

    #[test]
    fn an_oversized_piped_password_is_rejected() {
        let mut exact = vec![b'x'; MAX_PASSWORD_BYTES];
        exact.extend_from_slice(b"\r\n");
        assert_eq!(
            read_line(&mut io::Cursor::new(exact)).unwrap().len(),
            MAX_PASSWORD_BYTES
        );

        let mut too_long = vec![b'x'; MAX_PASSWORD_BYTES + 1];
        too_long.push(b'\n');
        let error = read_line(&mut io::Cursor::new(too_long)).unwrap_err();
        assert!(error.contains("too long"), "{error}");

        let huge = vec![b'x'; MAX_PASSWORD_BYTES * 4];
        let error = read_line(&mut io::Cursor::new(huge)).unwrap_err();
        assert!(error.contains("too long"), "{error}");
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn only_yes_is_yes() {
        for yes in ["y", "Y", " yes ", "YES"] {
            assert!(is_yes(yes), "{yes}");
        }
        for no in ["", "n", "no", "yep", "ok"] {
            assert!(!is_yes(no), "{no}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_is_an_error_not_a_panic() {
        let mut edit = LineEdit::default();
        edit.feed(0xff);
        assert!(edit.finish().is_err());
    }
}
