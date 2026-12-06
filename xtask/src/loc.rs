//! `cargo xtask loc`: production and test lines per crate, counted by the file budget. Every line
//! under a crate's `tests/` directory is a test.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use super::file_budget::{self, Lines};

pub(super) fn run(root: &Path, out: &mut impl Write) -> io::Result<bool> {
    let Some(sources) =
        file_budget::tracked_rust_files(root, file_budget::BUDGET_PATHSPECS, &mut io::stderr())?
    else {
        return Ok(false);
    };
    let Some(tests) = file_budget::tracked_rust_files(
        root,
        &[":(glob)crates/*/tests/**/*.rs"],
        &mut io::stderr(),
    )?
    else {
        return Ok(false);
    };
    write_table(&tally(root, &sources, &tests)?, out)?;
    Ok(true)
}

fn tally<'a>(
    root: &Path,
    sources: &'a [String],
    tests: &'a [String],
) -> io::Result<BTreeMap<&'a str, Lines>> {
    let mut table: BTreeMap<&str, Lines> = BTreeMap::new();
    for path in sources {
        *table.entry(crate_name(path)).or_default() += file_budget::read_lines(root, path)?;
    }
    for path in tests {
        let lines = file_budget::read_lines(root, path)?;
        table.entry(crate_name(path)).or_default().test += lines.physical();
    }
    Ok(table)
}

/// `crates/<name>/...` belongs to `<name>`; `xtask/...` belongs to `xtask`.
fn crate_name(path: &str) -> &str {
    path.strip_prefix("crates/")
        .unwrap_or(path)
        .split('/')
        .next()
        .unwrap_or_default()
}

fn write_table(table: &BTreeMap<&str, Lines>, out: &mut impl Write) -> io::Result<()> {
    let width = table
        .keys()
        .map(|name| name.len())
        .max()
        .unwrap_or(0)
        .max(5);
    writeln!(
        out,
        "{:<width$}  {:>10}  {:>10}  {:>10}",
        "crate", "production", "tests", "total"
    )?;
    let mut sum = Lines::default();
    for (name, lines) in table {
        write_row(out, name, width, *lines)?;
        sum += *lines;
    }
    write_row(out, "total", width, sum)
}

fn write_row(out: &mut impl Write, name: &str, width: usize, lines: Lines) -> io::Result<()> {
    writeln!(
        out,
        "{name:<width$}  {:>10}  {:>10}  {:>10}",
        lines.production,
        lines.test,
        lines.physical()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_file(dir: &Path, path: &str, contents: &str) {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, contents).unwrap();
    }

    #[test]
    fn totals_are_production_and_test_lines_per_crate() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "crates/alpha/src/lib.rs",
            "fn a() {}\n#[cfg(test)]\nmod t {\n}\n",
        );
        write_file(dir.path(), "crates/alpha/src/extra.rs", "x\ny\n");
        write_file(dir.path(), "crates/alpha/tests/it.rs", "a\nb\nc\n");
        write_file(dir.path(), "crates/beta/build.rs", "fn main() {}\n");
        write_file(
            dir.path(),
            "xtask/src/main.rs",
            "fn main() {}\n#[cfg(test)]\nmod t {\n    #[test]\n    fn t() {}\n}\n",
        );
        let sources = [
            "crates/alpha/src/lib.rs",
            "crates/alpha/src/extra.rs",
            "crates/beta/build.rs",
            "xtask/src/main.rs",
        ]
        .map(str::to_owned);
        let tests = ["crates/alpha/tests/it.rs".to_owned()];

        let table = tally(dir.path(), &sources, &tests).unwrap();
        assert_eq!(
            table["alpha"],
            Lines {
                production: 3,
                test: 6
            }
        );
        assert_eq!(
            table["beta"],
            Lines {
                production: 1,
                test: 0
            }
        );
        assert_eq!(
            table["xtask"],
            Lines {
                production: 1,
                test: 5
            }
        );

        let mut out = Vec::new();
        write_table(&table, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let total: Vec<&str> = text.lines().last().unwrap().split_whitespace().collect();
        assert_eq!(total, ["total", "5", "11", "16"]);
    }

    #[test]
    fn crate_names_come_from_the_crates_directory_or_the_xtask_root() {
        assert_eq!(
            crate_name("crates/warframe-market/src/http.rs"),
            "warframe-market"
        );
        assert_eq!(crate_name("xtask/src/loc.rs"), "xtask");
    }
}
