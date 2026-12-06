//! Small pure helpers shared by the projections that build Slint rows.

use std::fmt::Display;

use slint::{ModelRc, VecModel};
use thumbnails::ARTWORK_BASE_URL;
use warframe_acquisition::CatalogIndex;

/// The artwork URL for a catalogue image name.
pub(crate) fn artwork_url(name: &str) -> String {
    format!("{ARTWORK_BASE_URL}{name}")
}

/// The artwork URL of the item at `path`, or an empty string when the catalogue has none.
pub(crate) fn item_artwork_url(catalog: Option<&CatalogIndex>, path: &str) -> String {
    catalog
        .and_then(|catalog| catalog.artwork_name(path))
        .map(artwork_url)
        .unwrap_or_default()
}

/// The text shown in place of artwork: blueprints get "BP", everything else a diamond.
pub(crate) fn fallback_glyph(path: &str) -> &'static str {
    if path.ends_with("Blueprint") {
        "BP"
    } else {
        "◇"
    }
}

/// A model holding one default row, the placeholder before artwork loads.
pub(crate) fn empty_artwork<T: Clone + Default + 'static>() -> ModelRc<T> {
    ModelRc::new(VecModel::from(vec![T::default()]))
}

/// An integer with comma thousands separators.
pub(crate) fn grouped(value: impl Display) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_inserts_commas_every_three_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn blueprints_get_the_bp_glyph() {
        assert_eq!(fallback_glyph("/Lotus/Recipes/FrameBlueprint"), "BP");
        assert_eq!(fallback_glyph("/Lotus/Items/Cell"), "◇");
    }
}
