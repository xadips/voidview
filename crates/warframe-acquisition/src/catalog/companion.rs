//! Which companion mods are made for one companion model rather than a whole family.

/// A value kept for lookups that never makes two metadata records conflict: duplicate catalogue
/// rows for one path are judged by what identifies the item, and these only describe it.
#[derive(Clone, Debug, Default)]
pub(super) struct Incidental<T>(pub(super) T);

impl<T> PartialEq for Incidental<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<T> Eq for Incidental<T> {}

/// Companion-mod `compatName` values that name a family rather than one model.
const COMPANION_FAMILY_COMPAT: [&str; 9] = [
    "sentinel",
    "robotic",
    "beast",
    "companion",
    "kavat",
    "claws",
    "kavat claws",
    "predasite",
    "vulpaphyla",
];

/// Whether a catalogue row is a companion mod whose `compatName` names a specific model.
pub(super) fn is_native_precept(item_type: &str, compat_name: Option<&str>) -> bool {
    item_type.eq_ignore_ascii_case("Companion Mod")
        && compat_name.is_some_and(|compat| {
            !COMPANION_FAMILY_COMPAT
                .iter()
                .any(|family| compat.eq_ignore_ascii_case(family))
        })
}
