pub(crate) mod source;

use std::collections::BTreeMap;

const MAX_HTML: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 250_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_CELL: usize = 256;

#[derive(Default)]
pub(crate) struct DropTables {
    chances: BTreeMap<(String, String, String), Option<f64>>,
    locations: BTreeMap<String, Vec<String>>,
    reward_rows: BTreeMap<(String, String), Vec<(String, f64)>>,
}

fn decode(text: &str) -> Option<String> {
    let mut result = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        result.push_str(before);
        let (entity, next) = after.split_once(';')?;
        let ch = match entity {
            "amp" => '&',
            "quot" => '"',
            "apos" | "#39" => '\'',
            "lt" => '<',
            "gt" => '>',
            "nbsp" => ' ',
            value if value.starts_with("#x") => {
                char::from_u32(u32::from_str_radix(&value[2..], 16).ok()?)?
            }
            value if value.starts_with('#') => char::from_u32(value[1..].parse().ok()?)?,
            _ => return None,
        };
        result.push(ch);
        rest = next;
    }
    result.push_str(rest);
    Some(result.trim().to_owned())
}

fn percent(text: &str) -> Option<f64> {
    let value = text
        .rsplit_once('(')?
        .1
        .strip_suffix(")")?
        .strip_suffix('%')?
        .parse::<f64>()
        .ok()?;
    (value.is_finite() && (0.0..=100.0).contains(&value)).then_some(value)
}

fn cells(row: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut result = Vec::new();
    let mut rest = row;
    while let Some((_, after)) = rest.split_once(&open) {
        let Some((_, after)) = after.split_once('>') else {
            break;
        };
        let Some((cell, next)) = after.split_once(&close) else {
            break;
        };
        if cell.len() > MAX_CELL || cell.contains('<') {
            return Vec::new();
        }
        let Some(value) = decode(cell) else {
            return Vec::new();
        };
        result.push(value);
        rest = next;
    }
    result
}

impl DropTables {
    pub(crate) fn parse(html: &[u8]) -> Option<Self> {
        if html.len() > MAX_HTML {
            return None;
        }
        let html = std::str::from_utf8(html).ok()?;
        let mut result = Self::default();
        let mission_html = html
            .split_once("<h3 id=\"missionRewards\">")?
            .1
            .split_once("<h3 id=\"relicRewards\">")?
            .0;
        let relic_html = html
            .split_once("<h3 id=\"relicRewards\">")?
            .1
            .split_once("<h3 id=\"keyRewards\">")?
            .0;
        let mut section: Option<(String, String)> = None;
        let mut mission = String::new();
        let mut rotation = String::new();
        let mut rows = 0;
        let mut entries = 0usize;
        for chunk in mission_html
            .split("<tr")
            .skip(1)
            .chain(relic_html.split("<tr").skip(1))
        {
            rows += 1;
            if rows > MAX_ROWS {
                return None;
            }
            let (_, chunk) = chunk.split_once('>')?;
            let (row, _) = chunk.split_once("</tr>")?;
            let headers = cells(row, "th");
            if let Some(header) = headers.first() {
                if let Some((name, refinement)) = header.split_once(" Relic (")
                    && let Some(refinement) = refinement.strip_suffix(')')
                {
                    section = Some((name.to_owned(), refinement.to_owned()));
                } else {
                    section = None;
                    if header.starts_with("Rotation ") {
                        rotation.clone_from(header);
                    } else {
                        mission.clone_from(header);
                        rotation.clear();
                    }
                }
                continue;
            }
            let fields = cells(row, "td");
            if fields.len() != 2 {
                continue;
            }
            let Some(chance) = percent(&fields[1]) else {
                continue;
            };
            if section.is_some() || fields[0].ends_with(" Relic") {
                entries += 1;
                if entries > MAX_ENTRIES {
                    return None;
                }
            }
            if let Some((relic, refinement)) = &section {
                let label = fields[0].to_lowercase();
                let rows = result
                    .reward_rows
                    .entry((relic.clone(), refinement.clone()))
                    .or_default();
                if rows.len() < 33 {
                    rows.push((label.clone(), chance));
                }
                let key = (relic.clone(), refinement.clone(), label);
                result
                    .chances
                    .entry(key)
                    .and_modify(|previous| {
                        if *previous != Some(chance) {
                            *previous = None;
                        }
                    })
                    .or_insert(Some(chance));
            } else if let Some(relic) = fields[0].strip_suffix(" Relic")
                && !mission.is_empty()
                && mission.contains('/')
            {
                let label = if rotation.is_empty() {
                    format!("{mission} · {chance:.2}%")
                } else {
                    format!("{mission} · {rotation} · {chance:.2}%")
                };
                let entries = result.locations.entry(relic.to_owned()).or_default();
                if entries.len() < 512 {
                    entries.push(label);
                } else if let Some(last) = entries.last_mut() {
                    *last = "Additional sources omitted".to_owned();
                }
            }
        }
        (!result.chances.is_empty()).then_some(result)
    }

    pub(crate) fn chance(&self, relic: &str, refinement: &str, reward: &str) -> Option<f64> {
        self.chances
            .get(&(
                relic.to_owned(),
                refinement.to_owned(),
                reward.to_lowercase(),
            ))
            .copied()
            .flatten()
    }

    pub(crate) fn rewards(&self, relic: &str, refinement: &str) -> &[(String, f64)] {
        self.reward_rows
            .get(&(relic.to_owned(), refinement.to_owned()))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn missions(&self, relic: &str) -> &[String] {
        self.locations.get(relic).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_oversized_and_malformed_cells() {
        let header = "X".repeat(MAX_CELL + 1);
        let html = format!(
            "<h3 id=\"missionRewards\"><tr><th>{header}</th></tr><h3 id=\"relicRewards\"><tr><th>Lith A1 Relic (Intact)</th></tr><tr><td>&bad;</td><td>10%</td><td>Rare (2%)</td></tr><tr><td>Valid</td><td>Rare (2%)</td></tr><h3 id=\"keyRewards\">"
        );
        let data = DropTables::parse(html.as_bytes()).unwrap();
        assert_eq!(data.chance("Lith A1", "Intact", "10%"), None);
        assert!(data.locations.is_empty());
    }

    #[test]
    fn parses_rewards_and_missions_without_merging_duplicates() {
        let html = br#"<h3 id="missionRewards"><tr><th>Void/Hepit (Capture)</th></tr><tr><td>Lith A14 Relic</td><td>Rare (6.67%)</td></tr><tr><td>Lith A14 Relic</td><td>Rare (6.67%)</td></tr><h3 id="relicRewards"><tr><th>Lith A14 Relic (Intact)</th></tr><tr><td>2X Form &amp; Shape</td><td>Common (25.33%)</td></tr><tr><td>Test</td><td>Rare (2.00%)</td></tr><tr><td>Test</td><td>Rare (3.00%)</td></tr><h3 id="keyRewards">"#;
        let data = DropTables::parse(html).unwrap();
        assert_eq!(
            data.chance("Lith A14", "Intact", "2X Form & Shape"),
            Some(25.33)
        );
        assert_eq!(data.chance("Lith A14", "Intact", "Test"), None);
        assert_eq!(
            data.rewards("Lith A14", "Intact")[1..],
            [("test".into(), 2.0), ("test".into(), 3.0)]
        );
        assert_eq!(data.missions("Lith A14").len(), 2);
        assert!(DropTables::parse(b"<tr>broken").is_none());
    }
}
