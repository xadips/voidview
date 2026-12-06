//! Whether a unique-gear copy is still as the game issued it, which trading requires.

/// Whether one gear copy is still as the game issued it, which is what trading requires. Affinity
/// (not rank: Forma resets rank but leaves the polarity), Forma, an Orokin Reactor or Catalyst,
/// any other installed feature, modular parts and a focus lens all make a copy untradeable. An
/// unreadable value counts as altered rather than clean.
pub(super) fn copy_is_unaltered(row: &serde_json::Value) -> bool {
    ["XP", "Polarized", "Features", "ModularParts", "FocusLens"]
        .into_iter()
        .all(|key| !row.get(key).is_some_and(field_is_set))
}

fn field_is_set(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Number(number) => number.as_f64() != Some(0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(fields) => !fields.is_empty(),
        serde_json::Value::Bool(flag) => *flag,
    }
}
