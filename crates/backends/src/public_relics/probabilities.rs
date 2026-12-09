//! Verify duplicate reward chances against the complete published table.
use std::collections::BTreeMap;
use warframe_acquisition::OfficialRelicReward;

pub(super) fn labels(
    rewards: &[OfficialRelicReward],
    names: &BTreeMap<String, String>,
) -> Vec<Option<String>> {
    rewards
        .iter()
        .map(|reward| {
            let path = reward.reward_name.replace("/Lotus/StoreItems/", "/Lotus/");
            names.get(&path).map(|name| {
                if reward.item_count > 1 {
                    format!("{}X {name}", reward.item_count).to_lowercase()
                } else {
                    name.to_lowercase()
                }
            })
        })
        .collect()
}

pub(super) fn resolve(
    rows: &[(String, f64)],
    rewards: &[OfficialRelicReward],
    labels: &[Option<String>],
) -> Option<Vec<f64>> {
    if rows.len() != 6
        || rewards.len() != 6
        || labels.len() != 6
        || (rows.iter().map(|row| row.1).sum::<f64>() - 100.0).abs() > 0.05
    {
        return None;
    }
    let mut published: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for (name, chance) in rows {
        published.entry(name).or_default().push(*chance);
    }
    let mut groups: BTreeMap<&str, Vec<&OfficialRelicReward>> = BTreeMap::new();
    for (reward, label) in rewards.iter().zip(labels) {
        groups.entry(label.as_deref()?).or_default().push(reward);
    }
    let mut counts = BTreeMap::new();
    for reward in rewards {
        *counts.entry(reward.rarity.as_str()).or_insert(0) += 1;
    }
    if counts.get("COMMON") != Some(&3)
        || counts.get("UNCOMMON") != Some(&2)
        || counts.get("RARE") != Some(&1)
    {
        return None;
    }
    let mut anchors = BTreeMap::new();
    for (label, group) in &groups {
        let chances = published.get(label)?;
        if chances.len() != group.len() {
            return None;
        }
        if group.len() == 1 {
            let tier = group[0].rarity.as_str();
            if anchors
                .insert(tier, chances[0])
                .is_some_and(|prior| prior != chances[0])
            {
                return None;
            }
        } else {
            let first = group[0];
            let path = first.reward_name.replace("/Lotus/StoreItems/", "/Lotus/");
            if group.iter().any(|reward| {
                reward.item_count != first.item_count
                    || reward.reward_name.replace("/Lotus/StoreItems/", "/Lotus/") != path
            }) {
                return None;
            }
        }
    }
    if anchors.len() != 3 || published.len() != groups.len() {
        return None;
    }
    for (label, group) in &groups {
        let mut expected: Vec<f64> = group
            .iter()
            .map(|reward| anchors[reward.rarity.as_str()])
            .collect();
        let mut actual = published[*label].clone();
        expected.sort_by(f64::total_cmp);
        actual.sort_by(f64::total_cmp);
        if expected != actual {
            return None;
        }
    }
    Some(
        rewards
            .iter()
            .map(|reward| anchors[reward.rarity.as_str()])
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fixture = (
        Vec<OfficialRelicReward>,
        Vec<Option<String>>,
        Vec<(String, f64)>,
    );

    fn fixture() -> Fixture {
        let specs = [
            ("rare", "RARE", 10.0),
            ("same", "UNCOMMON", 20.0),
            ("uncommon", "UNCOMMON", 20.0),
            ("same", "COMMON", 16.67),
            ("common", "COMMON", 16.67),
            ("common2", "COMMON", 16.66),
        ];
        let rewards = specs
            .iter()
            .map(|(name, rarity, _)| OfficialRelicReward {
                reward_name: format!("/Lotus/{name}"),
                item_count: 1,
                rarity: (*rarity).into(),
            })
            .collect();
        let labels = specs
            .iter()
            .map(|(name, _, _)| Some((*name).into()))
            .collect();
        let rows = specs
            .iter()
            .map(|(name, _, chance)| ((*name).into(), *chance))
            .collect();
        (rewards, labels, rows)
    }

    #[test]
    fn proves_only_complete_consistent_tables() {
        let (mut rewards, mut labels, mut rows) = fixture();
        // Bounded rounding permits 99.99%, but all anchors in one tier must agree.
        rows[5].1 = 16.67;
        rows.rotate_left(2);
        rewards.reverse();
        labels.reverse();
        assert_eq!(
            resolve(&rows, &rewards, &labels),
            Some(vec![16.67, 16.67, 16.67, 20.0, 20.0, 10.0])
        );
        let (mut no_anchor_rewards, mut no_anchor_labels, mut no_anchor_rows) = fixture();
        no_anchor_rows[5].1 = 16.67;
        no_anchor_rewards[5].reward_name = no_anchor_rewards[4].reward_name.clone();
        no_anchor_labels[5] = no_anchor_labels[4].clone();
        no_anchor_rows[5].0 = no_anchor_rows[4].0.clone();
        assert!(resolve(&no_anchor_rows, &no_anchor_rewards, &no_anchor_labels).is_none());
        let mut changed = rows.clone();
        changed[0].0 = "changed".into();
        assert!(resolve(&changed, &rewards, &labels).is_none());
        let mut missing = labels.clone();
        missing[1] = missing[0].clone();
        assert!(resolve(&rows, &rewards, &missing).is_none());
        let mut conflicting = rows.clone();
        conflicting
            .iter_mut()
            .find(|row| row.0 == "common")
            .unwrap()
            .1 = 16.66;
        assert!(resolve(&conflicting, &rewards, &labels).is_none());
        let mut total = rows.clone();
        total.iter_mut().for_each(|row| row.1 += 1.0);
        assert!(resolve(&total, &rewards, &labels).is_none());
        let mut different_id = rewards.clone();
        different_id[2].reward_name = "/Lotus/different".into();
        assert!(resolve(&rows, &different_id, &labels).is_none());
    }
}
