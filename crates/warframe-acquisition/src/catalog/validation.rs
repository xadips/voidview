//! Checks on catalogue names and image files before they enter the index.
use warframe_domain::is_image_file_name;

use super::CatalogError;

pub(super) fn validated_name(name: &str) -> Result<String, CatalogError> {
    // Strip the game's inline icon tag from shard names.
    let trimmed = name
        .strip_prefix('<')
        .and_then(|rest| rest.split_once('>'))
        .map_or(name, |(_, rest)| rest)
        .trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(CatalogError::InvalidMetadata);
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validated_image_name(
    image_name: Option<&str>,
) -> Result<Option<String>, CatalogError> {
    Ok(image_name.and_then(|value| {
        let value = value.trim();
        is_image_file_name(value, 256).then(|| base_shard_art(value))
    }))
}

/// Resolve Tauforged shard glow filenames to their base shard art.
fn base_shard_art(image_name: &str) -> String {
    if image_name.starts_with("ArchonShard")
        && image_name.ends_with("Glow.png")
        && image_name.contains("Mythic")
    {
        return image_name.replace("Mythic", "").replace("Glow", "");
    }
    image_name.to_owned()
}
