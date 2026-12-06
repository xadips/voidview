use super::{CatalogIndex, reward_name_matches};

impl CatalogIndex {
    /// The path a reward name refers to, among paths with a recipe. An exact name beats the
    /// blueprint-suffix trim, and the first exact spelling in catalogue order beats a later one.
    pub fn part_path_for_reward(&self, reward_name: &str) -> Option<&str> {
        let mut suffix_match = None;
        for path in self.part_parents.keys() {
            let name = match self.items.get(path.as_str()) {
                Some(metadata) => metadata.name(),
                None => continue,
            };
            if name == reward_name {
                return Some(path);
            }
            if suffix_match.is_none() && reward_name_matches(name, reward_name) {
                suffix_match = Some(path);
            }
        }
        suffix_match.map(String::as_str)
    }

    /// Resolve only when the preferred reward spelling identifies exactly one path.
    pub fn unique_part_path_for_reward(&self, reward_name: &str) -> Option<&str> {
        let mut exact = None;
        let mut fuzzy = (None, 0_u8);
        for path in self.part_parents.keys() {
            let Some(metadata) = self.items.get(path.as_str()) else {
                continue;
            };
            let name = metadata.name();
            if name == reward_name {
                if exact.replace(path.as_str()).is_some() {
                    return None;
                }
            } else if fuzzy.1 < 2 && reward_name_matches(name, reward_name) {
                fuzzy = (fuzzy.0.or(Some(path.as_str())), fuzzy.1 + 1);
            }
        }
        // Any exact spelling decides; fuzzy matches count only when no exact one exists.
        exact.or(if fuzzy.1 == 1 { fuzzy.0 } else { None })
    }
}
