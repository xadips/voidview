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
        let matching = |exact: bool| {
            self.part_parents.keys().filter_map(move |path| {
                let name = self.items.get(path.as_str())?.name();
                (if exact {
                    name == reward_name
                } else {
                    reward_name_matches(name, reward_name)
                })
                .then_some(path.as_str())
            })
        };
        let mut exact = matching(true);
        if let Some(path) = exact.next() {
            return exact.next().is_none().then_some(path);
        }
        let mut fuzzy = matching(false);
        let path = fuzzy.next()?;
        fuzzy.next().is_none().then_some(path)
    }
}
