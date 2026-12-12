use super::{Currency, Query, Row, query};
use crate::collection::RelicHoldings;
use warframe_acquisition::{PriceTable, RelicRewardIndex};

#[derive(Debug, PartialEq)]
pub struct Recommendation {
    pub name: String,
    pub refinement: Option<&'static str>,
    pub count: u32,
    pub platinum: f64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Recommendations {
    pub rows: Vec<Recommendation>,
    /// At least one eligible owned refinement lacks a complete valuation.
    pub unpriced: bool,
}

const REFINEMENTS: [&str; 4] = ["Intact", "Exceptional", "Flawless", "Radiant"];

/// The four best distinct owned relics, using the best refinement actually held for each.
pub fn recommend(
    index: &RelicRewardIndex,
    prices: &PriceTable,
    holdings: &RelicHoldings,
    era: &str,
) -> Recommendations {
    let single_era = match era {
        "Lith" | "Meso" | "Neo" | "Axi" | "Requiem" | "Vanguard" => Some(era.to_owned()),
        "Omnia" => None,
        _ => return Recommendations::default(),
    };
    rank(
        query(
            index,
            None,
            Some(prices),
            Some(holdings),
            &Query {
                era: single_era,
                owned_only: true,
                currency: Currency::Platinum,
                players: 1,
                ..Query::default()
            },
        ),
        era,
    )
}

fn rank(rows: Vec<Row>, era: &str) -> Recommendations {
    let mut unpriced = false;
    let mut recommendations: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            let Some(relic_era) = row.name.split_whitespace().next() else {
                return false;
            };
            relic_era == era
                || era == "Omnia" && matches!(relic_era, "Lith" | "Meso" | "Neo" | "Axi")
        })
        .filter_map(|row| {
            let owned = row.owned?;
            unpriced |= owned.iter().zip(row.values).any(|(count, value)| {
                count.is_some_and(|count| count.count > 0) && value.is_none()
            });
            let (index, count, platinum) = owned
                .into_iter()
                .zip(row.values)
                .enumerate()
                .filter_map(|(index, (count, value))| {
                    let count = count?.count;
                    (count > 0).then_some((index, count, value?))
                })
                .max_by(|a, b| {
                    a.2.total_cmp(&b.2)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| b.0.cmp(&a.0))
                })?;
            Some(Recommendation {
                name: row.name,
                refinement: (!row.unrefinable).then_some(REFINEMENTS[index]),
                count,
                platinum,
            })
        })
        .collect();
    recommendations.sort_by(|a, b| {
        b.platinum
            .total_cmp(&a.platinum)
            .then_with(|| a.name.cmp(&b.name))
    });
    recommendations.truncate(4);
    Recommendations {
        rows: recommendations,
        unpriced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relics::OwnedCount;

    fn row(name: &str, counts: [u32; 4], values: [Option<f64>; 4]) -> Row {
        Row {
            name: name.into(),
            vaulted: None,
            unrefinable: name == "Requiem Eterna",
            owned: Some(counts.map(|count| {
                Some(OwnedCount {
                    count,
                    complete: true,
                })
            })),
            values,
            gains: [None; 4],
        }
    }

    #[test]
    fn ranking_uses_one_owned_refinement_per_relic_and_the_selected_era() {
        let known = |name, value| row(name, [1, 0, 0, 0], [Some(value), None, None, None]);
        let rows = vec![
            known("Requiem Eterna", 100.0),
            known("Neo D1", 40.0),
            known("Meso M1", 30.0),
            known("Lith A1", 20.0),
            known("Lith B1", 15.0),
            known("Axi C1", 12.0),
            row(
                "Meso A1",
                [2, 0, 3, 0],
                [Some(10.0), None, Some(11.0), Some(80.0)],
            ),
            row("Meso B1", [1, 0, 0, 0], [None, None, None, Some(90.0)]),
        ];
        let meso = rank(rows.clone(), "Meso");
        assert_eq!(meso.rows.len(), 2);
        assert!(meso.unpriced);
        assert_eq!(
            meso.rows[1],
            Recommendation {
                name: "Meso A1".into(),
                refinement: Some("Flawless"),
                count: 3,
                platinum: 11.0,
            }
        );
        let omnia = rank(rows.clone(), "Omnia");
        assert_eq!(
            omnia
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["Neo D1", "Meso M1", "Lith A1", "Lith B1"],
        );
        let requiem = rank(rows, "Requiem");
        assert_eq!(requiem.rows[0].name, "Requiem Eterna");
        assert_eq!(requiem.rows[0].refinement, None);
    }

    #[test]
    fn unpriced_owned_refinements_are_reported_for_the_selected_era() {
        let priced = row("Lith A1", [1, 0, 0, 0], [Some(10.0), None, None, None]);
        let unpriced = row("Lith B1", [1, 0, 0, 0], [None; 4]);
        let other_era = row("Neo C1", [1, 0, 0, 0], [None; 4]);
        let partial = rank(vec![priced.clone(), unpriced.clone()], "Lith");
        assert!(partial.unpriced);
        assert_eq!(partial.rows.len(), 1);
        let missing = rank(vec![unpriced], "Lith");
        assert!(missing.unpriced);
        assert!(missing.rows.is_empty());
        let complete = rank(vec![priced, other_era], "Lith");
        assert!(!complete.unpriced);
    }
}
