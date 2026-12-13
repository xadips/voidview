use crate::CollectionProgressRow;
use runtime::collection::ChecklistCounts;

pub(super) fn progress_row(category: &str, counts: &ChecklistCounts) -> CollectionProgressRow {
    let total = counts.owned + counts.unowned + counts.unknown;
    let ownership = format!("{} / {total}", counts.owned);
    let mut ownership_details = Vec::new();
    if counts.unowned > 0 {
        ownership_details.push(format!("{} unowned", counts.unowned));
    }
    if counts.unknown > 0 {
        ownership_details.push(format!("{} without ownership data", counts.unknown));
    }
    let applicable_or_unknown = counts.mastery_known + counts.mastery_unknown;
    let mastery = if applicable_or_unknown == 0 {
        format!("Not applicable ({})", counts.mastery_not_applicable)
    } else {
        format!("{} / {applicable_or_unknown}", counts.mastered)
    };
    let mut mastery_details = Vec::new();
    let unmastered = counts.mastery_known - counts.mastered;
    if unmastered > 0 {
        mastery_details.push(format!("{unmastered} unmastered"));
    }
    if counts.mastery_unknown > 0 {
        mastery_details.push(format!("{} unknown", counts.mastery_unknown));
    }
    if counts.mastery_not_applicable > 0 && applicable_or_unknown > 0 {
        mastery_details.push(format!("{} not applicable", counts.mastery_not_applicable));
    }
    let ownership_detail = ownership_details.join(" · ");
    let mastery_detail = mastery_details.join(" · ");
    CollectionProgressRow {
        category: category.into(),
        ownership: ownership.into(),
        ownership_detail: ownership_detail.into(),
        mastery: mastery.into(),
        mastery_detail: mastery_detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_counts_distinguish_unknown_and_inapplicable_entries() {
        let row = progress_row(
            "Fixture",
            &ChecklistCounts {
                owned: 3,
                unowned: 2,
                unknown: 1,
                mastered: 2,
                mastery_known: 3,
                mastery_unknown: 1,
                mastery_not_applicable: 2,
            },
        );
        assert_eq!(row.ownership, "3 / 6");
        assert_eq!(row.mastery, "2 / 4");
        assert_eq!(row.ownership_detail, "2 unowned · 1 without ownership data");
        assert_eq!(
            row.mastery_detail,
            "1 unmastered · 1 unknown · 2 not applicable"
        );
        let resources = progress_row(
            "Resources",
            &ChecklistCounts {
                owned: 3,
                mastery_not_applicable: 3,
                ..Default::default()
            },
        );
        assert_eq!(resources.ownership, "3 / 3");
        assert_eq!(resources.ownership_detail, "");
        assert_eq!(resources.mastery, "Not applicable (3)");
        assert_eq!(resources.mastery_detail, "");
    }
}
