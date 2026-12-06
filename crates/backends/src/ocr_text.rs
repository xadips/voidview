//! Shared text helpers over recognized OCR words.

use recognize::OcrWord;

/// Joins recognized word texts with single spaces.
pub(crate) trait JoinedText {
    fn joined_text(&self) -> String;
}

impl JoinedText for [OcrWord] {
    fn joined_text(&self) -> String {
        self.iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub(crate) fn line_text(line: &recognize::OcrLine) -> String {
    line.words.joined_text()
}

/// Whitespace-free lowercase form used to compare printed names.
pub(crate) fn compact(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a non-empty `rect` lies entirely inside a crop of the same origin.
pub(crate) fn in_crop(crop: recognize::PixelRect, rect: recognize::PixelRect) -> bool {
    rect.width > 0
        && rect.height > 0
        && rect
            .x
            .checked_add(rect.width)
            .is_some_and(|right| right <= crop.width)
        && rect
            .y
            .checked_add(rect.height)
            .is_some_and(|bottom| bottom <= crop.height)
}
