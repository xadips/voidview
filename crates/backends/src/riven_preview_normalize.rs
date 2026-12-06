use super::*;

// Join explanatory lines to the preceding stat while preserving the signed rows that follow.
// Only the known condition for that stat can support a complete, graded preview.
pub(super) fn normalize_body(rows: &[&str], export: Option<&RivenExport>) -> (String, bool) {
    let rows = rows
        .iter()
        .map(|line| {
            let line = spaced_percent((*line).to_owned());
            if let Some((head, qualifier)) = line.split_once('(').filter(|(head, _)| {
                head.starts_with(['+', '-', 'x', 'X'])
                    && head
                        .trim_end()
                        .chars()
                        .last()
                        .is_some_and(char::is_alphabetic)
            }) {
                format!(
                    "{} ({qualifier}",
                    normalize_export_name(head.trim_end().to_owned(), export)
                )
            } else {
                normalize_export_name(line, export)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    cycle::normalize_qualifiers(&rows)
}

fn spaced_percent(line: String) -> String {
    let Some(percent) = line.find('%') else {
        return line;
    };
    if line[percent + 1..].starts_with(|c: char| c.is_alphabetic()) {
        let mut spaced = line;
        spaced.insert(percent + 1, ' ');
        spaced
    } else {
        line
    }
}

// OCR can omit spaces inside a stat name. Accept only an unambiguous exported name with the
// same unit; do not guess letters, numeric values, signs or an unknown name.
fn normalize_export_name(line: String, export: Option<&RivenExport>) -> String {
    let Some(data) = export else { return line };
    let mut stats = cycle::parse_stats(&line);
    if stats.len() != 1 {
        return line;
    }
    let stat = stats.remove(0);
    let compact = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let key = compact(&stat.name);
    let names: BTreeSet<String> = data
        .classes
        .iter()
        .flat_map(|(class, bases)| {
            bases.iter().filter_map(|(tag, base)| {
                let name = stat_name(tag, class.is_melee());
                (base.unit == stat.unit && compact(&name) == key).then_some(name)
            })
        })
        .collect();
    if names.len() != 1 {
        return line;
    }
    let name = names.into_iter().next().expect("one name");
    if name == stat.name {
        return line;
    }
    let Some(prefix) = stat.text.strip_suffix(&stat.name) else {
        return line;
    };
    format!("{} {}", prefix.trim_end(), name)
}
