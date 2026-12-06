//! The character dictionary of a PP-OCR recognition model, read from its `inference.yml`.
//!
//! Class 0 is the CTC blank, classes `1..=len` are the dictionary entries in file order, and the
//! class after them is the space (PaddleOCR appends it; the model has an output for it).

use crate::engine::OcrError;

/// Class index of the CTC blank.
pub const BLANK: usize = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dictionary {
    /// `chars[class - 1]` for the classes `1..=chars.len()`, then the space.
    chars: Vec<char>,
}

impl Dictionary {
    /// Parse the `PostProcess: character_dict:` list of a PaddleOCR `inference.yml`. Only the
    /// shapes PaddleOCR writes are accepted: one character per `  - ` line, plain or single
    /// quoted. Anything else is an error rather than a guess.
    pub fn from_yaml(text: &str) -> Result<Self, OcrError> {
        let bad = OcrError::Engine("unreadable character dictionary");
        let mut lines = text.lines();
        let mut in_post_process = false;
        let mut decoder_ok = false;
        for line in lines.by_ref() {
            if line == "PostProcess:" {
                in_post_process = true;
            } else if in_post_process && line.trim() == "name: CTCLabelDecode" {
                decoder_ok = true;
            } else if in_post_process && line.trim_end() == "  character_dict:" {
                break;
            } else if !line.starts_with(' ') && !line.is_empty() {
                in_post_process = false;
            }
        }
        if !decoder_ok {
            return Err(bad);
        }
        let mut chars = Vec::new();
        for line in lines {
            let Some(item) = line.strip_prefix("  - ") else {
                break;
            };
            chars.push(scalar(item).ok_or(bad.clone())?);
        }
        if chars.is_empty() {
            return Err(bad);
        }
        Ok(Self { chars })
    }

    #[cfg(test)]
    pub fn from_chars(chars: &[char]) -> Self {
        Self {
            chars: chars.to_vec(),
        }
    }

    /// Number of classes a matching model outputs: blank, dictionary, space.
    pub fn classes(&self) -> usize {
        self.chars.len() + 2
    }

    /// The character of `class`; `None` for the blank and out-of-range classes.
    pub fn char_of(&self, class: usize) -> Option<char> {
        match class {
            BLANK => None,
            c if c <= self.chars.len() => Some(self.chars[c - 1]),
            c if c == self.chars.len() + 1 => Some(' '),
            _ => None,
        }
    }

    /// The class that emits `ch`.
    pub fn class_of(&self, ch: char) -> Option<usize> {
        if ch == ' ' {
            return Some(self.chars.len() + 1);
        }
        self.chars.iter().position(|&c| c == ch).map(|i| i + 1)
    }

    #[cfg(test)]
    pub fn space_class(&self) -> usize {
        self.chars.len() + 1
    }
}

/// One YAML scalar naming exactly one character.
fn scalar(item: &str) -> Option<char> {
    let item = item.trim_end_matches('\r');
    let text = if let Some(inner) = item.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'')?;
        inner.replace("''", "'")
    } else if item.starts_with('"') {
        return None;
    } else {
        item.to_owned()
    };
    let mut chars = text.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "Global:\n  model_name: x\nPostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '0'\n  - A\n  - '!'\n  - ''''\n  - '\"'\n  - \\\n  - é\n  - '{'\nOther:\n  - not here\n";

    #[test]
    fn parses_plain_and_quoted_scalars() {
        let dict = Dictionary::from_yaml(YAML).unwrap();
        let chars: Vec<char> = (1..=8).map(|c| dict.char_of(c).unwrap()).collect();
        assert_eq!(chars, ['0', 'A', '!', '\'', '"', '\\', 'é', '{']);
        assert_eq!(dict.classes(), 10);
        assert_eq!(dict.char_of(9), Some(' '));
        assert_eq!(dict.char_of(10), None);
        assert_eq!(dict.char_of(BLANK), None);
        assert_eq!(dict.space_class(), 9);
    }

    #[test]
    fn classes_round_trip() {
        let dict = Dictionary::from_yaml(YAML).unwrap();
        for class in 1..dict.classes() {
            let ch = dict.char_of(class).unwrap();
            assert_eq!(dict.class_of(ch), Some(class));
        }
        assert_eq!(dict.class_of('Z'), None);
    }

    #[test]
    fn rejects_other_decoders_and_odd_scalars() {
        assert!(
            Dictionary::from_yaml("PostProcess:\n  name: Other\n  character_dict:\n  - a\n")
                .is_err()
        );
        assert!(Dictionary::from_yaml("Global:\n  a: b\n").is_err());
        let wrap = |item: &str| {
            format!("PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - {item}\n")
        };
        assert!(Dictionary::from_yaml(&wrap("ab")).is_err());
        assert!(Dictionary::from_yaml(&wrap("\"a\"")).is_err());
        assert!(Dictionary::from_yaml(&wrap("''")).is_err());
        assert!(Dictionary::from_yaml(&wrap("a")).is_ok());
        assert!(
            Dictionary::from_yaml("PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n")
                .is_err()
        );
    }
}
