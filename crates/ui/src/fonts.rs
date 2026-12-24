//! Symbol glyphs on Windows. The bundled faces lack most of the symbols the window draws (▾, ★, ◇),
//! so those come from a system font. Fontique asks `DirectWrite` for a fallback using sample text of
//! the script: the common script, which a lone symbol has, has no sample and gets no fallback, and
//! the Latin sample, used for a symbol beside a word, finds a text face without the symbols.

use slint::fontique_012::{
    fontique::{FallbackKey, FamilyId, Script},
    shared_collection,
};

/// Part of every supported Windows version.
const SYMBOL_FAMILY: &str = "Segoe UI Symbol";
const SCRIPTS: [Script; 2] = [Script::COMMON, Script::from_bytes(*b"Latn")];

/// Adds the Windows symbol font to the fallbacks of symbols and of the Latin text around them.
/// Call it after the renderer is selected and before the window is built, which measures text.
pub fn add_symbol_fallback() {
    let mut collection = shared_collection();
    let Some(symbols) = collection.family_id(SYMBOL_FAMILY) else {
        tracing::warn!(family = SYMBOL_FAMILY, "symbol font is not installed");
        return;
    };
    for script in SCRIPTS {
        let key = FallbackKey::new(script, None);
        let mut families: Vec<FamilyId> = collection.fallback_families(key).collect();
        if !families.contains(&symbols) {
            families.push(symbols);
            collection.set_fallbacks(key, families.into_iter());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use slint::fontique_012::fontique::{GenericFamily, QueryFamily, QueryStatus, SourceCache};

    use super::*;

    /// The family that draws `symbol`, searched the way Slint does after the requested family.
    fn family_for(symbol: char, script: Script) -> Option<FamilyId> {
        let mut collection = shared_collection();
        let mut sources = SourceCache::default();
        let mut query = collection.query(&mut sources);
        query.set_families([
            QueryFamily::Generic(GenericFamily::SystemUi),
            QueryFamily::Generic(GenericFamily::SansSerif),
        ]);
        query.set_fallbacks(FallbackKey::new(script, None));
        let mut family = None;
        query.matches_with(|font| {
            let glyph = font.charmap().and_then(|map| map.map(symbol));
            if glyph.is_some_and(|glyph| glyph != 0) {
                family = Some(font.family.0);
                return QueryStatus::Stop;
            }
            QueryStatus::Continue
        });
        family
    }

    fn symbols_in_the_window() -> BTreeSet<char> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "slint")
            })
            .flat_map(|path| {
                let source = std::fs::read_to_string(path).unwrap();
                source.chars().collect::<Vec<_>>()
            })
            .filter(|character| !character.is_ascii())
            .collect()
    }

    #[test]
    fn every_symbol_has_a_font_alone_and_beside_text() {
        crate::test_support::set_headless_platform(false);
        add_symbol_fallback();
        let symbols = symbols_in_the_window();
        assert!(symbols.contains(&'▾'), "the scan reads the interface files");
        for script in SCRIPTS {
            let missing: Vec<char> = symbols
                .iter()
                .copied()
                .filter(|symbol| family_for(*symbol, script).is_none())
                .collect();
            assert!(missing.is_empty(), "{script:?} has no font for {missing:?}");
        }
    }

    #[test]
    fn the_symbol_font_is_added_once_after_the_system_choice() {
        crate::test_support::set_headless_platform(false);
        let key = FallbackKey::new(Script::from_bytes(*b"Latn"), None);
        let before: Vec<_> = shared_collection().fallback_families(key).collect();
        add_symbol_fallback();
        add_symbol_fallback();
        let symbols = shared_collection().family_id(SYMBOL_FAMILY).unwrap();
        let after: Vec<_> = shared_collection().fallback_families(key).collect();
        assert_eq!(after, [before, vec![symbols]].concat());
        assert_eq!(family_for('▾', Script::COMMON), Some(symbols));
    }
}
