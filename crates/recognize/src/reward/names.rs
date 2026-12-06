//! How a card's name relates to the names other sources use for the same reward.

use warframe_domain::reward_name_matches;

/// Whether a card is the reward EE.log logged. The log's reward takes the catalogue's spelling
/// and a card the relic table's, which can add a count or a trailing `Blueprint`: the card
/// `1200X Kuva` is the logged `Kuva`.
pub fn names_logged_reward(card: &str, logged: &str) -> bool {
    reward_name_matches(logged, card) || reward_name_matches(card, logged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use warframe_domain::without_quantity;

    #[test]
    fn a_stacked_reward_matches_the_item_it_stacks() {
        assert!(reward_name_matches("Forma Blueprint", "2X Forma Blueprint"));
        // A count is digits then X; a first word that only ends in X is part of the name.
        assert!(!reward_name_matches("Forma Blueprint", "X Forma Blueprint"));
        assert!(!reward_name_matches(
            "Forma Blueprint",
            "2Y Forma Blueprint"
        ));
    }

    #[test]
    fn a_frame_part_matches_the_blueprint_that_builds_it() {
        assert!(reward_name_matches(
            "Lavos Prime Chassis",
            "Lavos Prime Chassis Blueprint"
        ));
        // The exact spelling wins before the suffix is trimmed.
        assert!(reward_name_matches(
            "Lavos Prime Blueprint",
            "Lavos Prime Blueprint"
        ));
        assert!(!reward_name_matches("Lavos Prime", "Lavos Prime Chassis"));
        assert!(!reward_name_matches(
            "Ayatan Amber Star",
            "Lavos Prime Chassis Blueprint"
        ));
    }

    #[test]
    fn without_quantity_needs_digits_then_x() {
        assert_eq!(
            without_quantity("2X Forma Blueprint"),
            Some("Forma Blueprint")
        );
        assert_eq!(without_quantity("1200X Kuva"), Some("Kuva"));
        assert_eq!(without_quantity("X Forma"), None);
        assert_eq!(without_quantity("Forma"), None);
        assert_eq!(without_quantity("Xaku Prime"), None);
    }

    #[test]
    fn a_stacked_card_satisfies_the_logged_item() {
        assert!(names_logged_reward("1200X Kuva", "Kuva"));
        assert!(names_logged_reward("Kuva", "1200X Kuva"));
        assert!(!names_logged_reward("Vasto Prime Stock", "Kuva"));
    }

    #[test]
    fn a_blueprint_card_satisfies_the_logged_recipe_and_back() {
        assert!(names_logged_reward(
            "Perigale Prime Blueprint",
            "Perigale Prime"
        ));
        assert!(!names_logged_reward(
            "Perigale Prime Receiver",
            "Perigale Prime Blueprint"
        ));
    }
}
