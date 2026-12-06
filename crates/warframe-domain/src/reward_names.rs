/// Whether catalogue and reward names identify the same item. Reward sources may include
/// `Blueprint` (for example, `Lavos Prime Chassis Blueprint`) while catalogue component names do
/// not; relic drops may also prefix a stack count such as `2X Forma Blueprint`.
pub fn reward_name_matches(catalog_name: &str, reward_name: &str) -> bool {
    let names = |reward: &str| {
        catalog_name == reward || reward.strip_suffix(" Blueprint") == Some(catalog_name)
    };
    names(reward_name) || without_quantity(reward_name).is_some_and(names)
}

/// The item a relic table's stacked reward names, `Forma Blueprint` for `2X Forma Blueprint`.
/// `None` when the first word is not a count: digits, then `X`.
pub fn without_quantity(reward_name: &str) -> Option<&str> {
    let (quantity, item) = reward_name.split_once(' ')?;
    quantity
        .strip_suffix('X')
        .filter(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit()))
        .map(|_| item)
}
