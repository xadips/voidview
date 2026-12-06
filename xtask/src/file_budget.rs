use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::ops::AddAssign;
use std::path::Path;
use std::process::Command;

/// Source files under the budget: crate sources and build scripts.
pub(super) const BUDGET_PATHSPECS: &[&str] = &[
    ":(glob)crates/*/src/**/*.rs",
    ":(glob)crates/*/build.rs",
    ":(glob)xtask/src/**/*.rs",
    "xtask/build.rs",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Measure {
    Production,
    Test,
}

impl Measure {
    const ALL: [Self; 2] = [Self::Production, Self::Test];

    fn limit(self) -> usize {
        match self {
            Self::Production => 900,
            Self::Test => 1200,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Test => "test",
        }
    }
}

/// A cap on one measure of one file, equal to that measure's current size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cap<'a> {
    path: &'a str,
    measure: Measure,
    max_lines: usize,
}

#[cfg(test)]
const fn cap(path: &str, measure: Measure, max_lines: usize) -> Cap<'_> {
    Cap {
        path,
        measure,
        max_lines,
    }
}

// Caps for files over a budget. `check` fails when a file shrinks below its cap or no longer
// needs one, so every cap lowers in the same change as the file it covers.
#[rustfmt::skip]
const EXCEPTIONS: &[Cap<'static>] = &[
];

/// Physical lines of one file. Production runs up to the first test module; a test module starts
/// at a column-0 `#[cfg(test)]` followed by column-0 attributes and a column-0 `mod <name> {`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Lines {
    pub(super) production: usize,
    pub(super) test: usize,
}

impl Lines {
    pub(super) fn count(source: &[u8]) -> Self {
        let lines: Vec<&[u8]> = source.split_inclusive(|byte| *byte == b'\n').collect();
        let split = (0..lines.len())
            .find(|&index| starts_test_module(&lines, index))
            .unwrap_or(lines.len());
        Self {
            production: split,
            test: lines.len() - split,
        }
    }

    pub(super) fn physical(self) -> usize {
        self.production + self.test
    }

    fn get(self, measure: Measure) -> usize {
        match measure {
            Measure::Production => self.production,
            Measure::Test => self.test,
        }
    }
}

impl AddAssign for Lines {
    fn add_assign(&mut self, other: Self) {
        self.production += other.production;
        self.test += other.test;
    }
}

fn starts_test_module(lines: &[&[u8]], index: usize) -> bool {
    if content(lines[index]) != b"#[cfg(test)]" {
        return false;
    }
    lines[index + 1..]
        .iter()
        .find(|line| !line.starts_with(b"#["))
        .is_some_and(|line| line.starts_with(b"mod ") && content(line).contains(&b'{'))
}

fn content(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

pub(super) fn check(root: &Path, log: &mut impl Write) -> io::Result<bool> {
    let Some(paths) = tracked_rust_files(root, BUDGET_PATHSPECS, log)? else {
        return Ok(false);
    };
    let mut sizes = BTreeMap::new();
    for path in &paths {
        sizes.insert(path.as_str(), read_lines(root, path)?);
    }
    let within_caps = check_files(&sizes, EXCEPTIONS, log)?;
    let ratchet = check_against_base(root, EXCEPTIONS, log)?;
    Ok(within_caps && ratchet)
}

/// Git-listed files matching `pathspecs`, sorted. Returns `None` after sending git's stderr to
/// `log` when git fails.
pub(super) fn tracked_rust_files(
    root: &Path,
    pathspecs: &[&str],
    log: &mut impl Write,
) -> io::Result<Option<Vec<String>>> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
        ])
        .args(pathspecs)
        .current_dir(root)
        .output()?;
    log.write_all(&output.stderr)?;
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    let mut paths: Vec<String> = stdout.split_terminator('\0').map(str::to_owned).collect();
    paths.sort();
    Ok(Some(paths))
}

pub(super) fn read_lines(root: &Path, path: &str) -> io::Result<Lines> {
    let source = fs::read(root.join(path))
        .map_err(|error| io::Error::new(error.kind(), format!("could not read {path}: {error}")))?;
    Ok(Lines::count(&source))
}

fn check_files(
    sizes: &BTreeMap<&str, Lines>,
    caps: &[Cap],
    log: &mut impl Write,
) -> io::Result<bool> {
    let mut passed = true;
    for (path, lines) in sizes {
        for measure in Measure::ALL {
            if let Some(problem) = size_problem(path, measure, lines.get(measure), caps) {
                writeln!(log, "{problem}")?;
                passed = false;
            }
        }
    }
    for cap in caps.iter().filter(|cap| !sizes.contains_key(cap.path)) {
        writeln!(
            log,
            "remove the unused line-budget exception for {}",
            cap.path
        )?;
        passed = false;
    }
    Ok(passed)
}

fn size_problem(path: &str, measure: Measure, size: usize, caps: &[Cap]) -> Option<String> {
    let (limit, name) = (measure.limit(), measure.name());
    let cap = caps
        .iter()
        .find(|cap| cap.path == path && cap.measure == measure);
    match cap {
        None => {
            (size > limit).then(|| format!("{path} has {size} {name} lines, exceeding {limit}"))
        }
        Some(_) if size <= limit => Some(format!(
            "remove the {name} line cap for {path}: it has {size} lines, within {limit}"
        )),
        Some(cap) if size > cap.max_lines => Some(format!(
            "{path} has {size} {name} lines, exceeding its cap of {}",
            cap.max_lines
        )),
        Some(cap) if size < cap.max_lines => Some(format!(
            "lower the {name} line cap for {path} from {} to {size}",
            cap.max_lines
        )),
        Some(_) => None,
    }
}

/// Why the ratchet compared nothing. A skip is for an unavailable origin/main;
/// a failure is anything else. The step names where it stopped.
enum Halt {
    Skipped(&'static str, String),
    Failed(&'static str, String),
}

fn check_against_base(root: &Path, caps: &[Cap], log: &mut impl Write) -> io::Result<bool> {
    match base_source(root) {
        Ok(source) => check_base_source(&source, caps, log),
        Err(halt) => report_halt(halt, log),
    }
}

fn check_base_source(source: &str, caps: &[Cap], log: &mut impl Write) -> io::Result<bool> {
    let Some(table) = cap_table(source) else {
        return report_halt(Halt::Failed("parse", "no cap table".into()), log);
    };
    let Some(base) = parse_caps(table) else {
        return report_halt(Halt::Failed("parse", "unreadable cap line".into()), log);
    };
    check_ratchet(caps, &base, log)
}

fn report_halt(halt: Halt, log: &mut impl Write) -> io::Result<bool> {
    let (passed, verb, step, reason) = match halt {
        Halt::Skipped(step, reason) => (true, "skipped", step, reason),
        Halt::Failed(step, reason) => (false, "failed", step, reason),
    };
    writeln!(log, "ratchet {verb} at {step}: {reason}")?;
    Ok(passed)
}

fn check_ratchet(caps: &[Cap], base: &[Cap], log: &mut impl Write) -> io::Result<bool> {
    let mut passed = true;
    for cap in caps {
        let name = cap.measure.name();
        let problem = match base
            .iter()
            .find(|old| old.path == cap.path && old.measure == cap.measure)
        {
            None => Some(format!(
                "new {name} line cap for {} is not allowed: origin/main has none",
                cap.path
            )),
            Some(old) if cap.max_lines > old.max_lines => Some(format!(
                "raising the {name} line cap for {} from {} to {} is not allowed",
                cap.path, old.max_lines, cap.max_lines
            )),
            Some(_) => None,
        };
        if let Some(problem) = problem {
            writeln!(log, "{problem}")?;
            passed = false;
        }
    }
    Ok(passed)
}

fn base_source(root: &Path) -> Result<String, Halt> {
    let base = git(root, &["merge-base", "HEAD", "origin/main"])
        .map_err(|reason| Halt::Skipped("merge-base", reason))?;
    git(
        root,
        &["show", &format!("{}:xtask/src/file_budget.rs", base.trim())],
    )
    .map_err(|reason| Halt::Failed("show", reason))
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(format!(
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// The body of the `EXCEPTIONS` table: the lines between its opening `= &[` and its `];`.
fn cap_table(source: &str) -> Option<&str> {
    let (_, rest) = source.split_once("const EXCEPTIONS:")?;
    let (_, rest) = rest.split_once("= &[\n")?;
    rest.split_once("];").map(|(body, _)| body)
}

fn parse_caps(table: &str) -> Option<Vec<Cap<'_>>> {
    table
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(parse_cap)
        .collect()
}

fn parse_cap(line: &str) -> Option<Cap<'_>> {
    let args = line.strip_prefix("cap(")?.strip_suffix("),")?;
    match args.split(", ").collect::<Vec<_>>().as_slice() {
        [path, measure, max_lines] => Some(Cap {
            path: path.strip_prefix('"')?.strip_suffix('"')?,
            measure: match *measure {
                "Measure::Production" => Measure::Production,
                "Measure::Test" => Measure::Test,
                _ => return None,
            },
            max_lines: max_lines.parse().ok()?,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(production: usize, test: usize) -> Lines {
        Lines { production, test }
    }

    fn files(sizes: &[(&str, Lines)], caps: &[Cap]) -> (bool, String) {
        let sizes: BTreeMap<&str, Lines> = sizes.iter().copied().collect();
        let mut log = Vec::new();
        let passed = check_files(&sizes, caps, &mut log).unwrap();
        (passed, String::from_utf8(log).unwrap())
    }

    fn ratchet(caps: &[Cap], base: &[Cap]) -> (bool, String) {
        let mut log = Vec::new();
        let passed = check_ratchet(caps, base, &mut log).unwrap();
        (passed, String::from_utf8(log).unwrap())
    }

    fn base_check(source: &str, caps: &[Cap]) -> (bool, String) {
        let mut log = Vec::new();
        let passed = check_base_source(source, caps, &mut log).unwrap();
        (passed, String::from_utf8(log).unwrap())
    }

    #[test]
    fn production_lines_stop_at_a_column_zero_test_module() {
        assert_eq!(
            Lines::count(b"a\nb\n#[cfg(test)]\nmod tests {\n}\n"),
            lines(2, 3)
        );
        assert_eq!(Lines::count(b"a\n    #[cfg(test)]\nb\n"), lines(3, 0));
        assert_eq!(
            Lines::count(b"a\n#[cfg(test)]\n#[allow(dead_code)]\nmod tests {\n}\n"),
            lines(1, 4)
        );
        assert_eq!(
            Lines::count(b"a\r\n#[cfg(test)]\r\nmod t {\r\n}"),
            lines(1, 3)
        );
        assert_eq!(Lines::count(b""), lines(0, 0));
    }

    #[test]
    fn early_test_only_items_and_bodiless_modules_are_production() {
        // kiosk_poller.rs keeps a test-only `use` above its production code.
        let early_use = b"#[cfg(test)]\nuse std::path::PathBuf;\nfn prod() {}\n";
        assert_eq!(Lines::count(early_use), lines(3, 0));
        assert_eq!(
            Lines::count(b"#[cfg(test)]\nfn helper() {}\nfn prod() {}\n"),
            lines(3, 0)
        );
        assert_eq!(
            Lines::count(b"#[cfg(test)]\nmod fixtures;\nfn prod() {}\n"),
            lines(3, 0)
        );
        assert_eq!(
            Lines::count(
                b"#[cfg(test)]\nuse std::path::PathBuf;\nfn prod() {}\n#[cfg(test)]\nmod tests {\n}\n"
            ),
            lines(3, 3)
        );
    }

    #[test]
    fn the_physical_total_counts_the_final_line_with_or_without_a_newline() {
        let source = b"x\n".repeat(900);
        assert_eq!(Lines::count(&source).physical(), 900);
        assert_eq!(Lines::count(&source[..source.len() - 1]).physical(), 900);
        let mut too_long = source;
        too_long.push(b'x');
        assert_eq!(Lines::count(&too_long).physical(), 901);
    }

    #[test]
    fn each_measure_has_its_own_budget_and_exact_cap() {
        let (passed, log) = files(&[("long.rs", lines(901, 0))], &[]);
        assert!(!passed);
        assert!(log.contains("long.rs has 901 production lines, exceeding 900"));

        let (passed, log) = files(&[("tests.rs", lines(10, 1201))], &[]);
        assert!(!passed);
        assert!(log.contains("tests.rs has 1201 test lines, exceeding 1200"));

        let (passed, log) = files(&[("ok.rs", lines(900, 1200))], &[]);
        assert!(passed, "{log}");

        let (passed, log) = files(
            &[("long.rs", lines(901, 0))],
            &[cap("long.rs", Measure::Production, 901)],
        );
        assert!(passed, "{log}");

        let (passed, log) = files(
            &[("tests.rs", lines(10, 1201))],
            &[cap("tests.rs", Measure::Production, 10)],
        );
        assert!(!passed);
        assert!(log.contains("remove the production line cap for tests.rs"));
    }

    #[test]
    fn caps_match_the_current_size_and_unused_caps_fail() {
        let big = [("big.rs", lines(1000, 0))];
        let (passed, log) = files(&big, &[cap("big.rs", Measure::Production, 1000)]);
        assert!(passed, "{log}");

        let (passed, log) = files(&big, &[cap("big.rs", Measure::Production, 1010)]);
        assert!(!passed);
        assert!(log.contains("lower the production line cap for big.rs from 1010 to 1000"));

        let (passed, log) = files(&big, &[cap("big.rs", Measure::Production, 990)]);
        assert!(!passed);
        assert!(log.contains("big.rs has 1000 production lines, exceeding its cap of 990"));

        let shrunk = [("big.rs", lines(950, 0))];
        let (passed, log) = files(&shrunk, &[cap("big.rs", Measure::Production, 1000)]);
        assert!(!passed);
        assert!(log.contains("lower the production line cap for big.rs from 1000 to 950"));

        let within = [("big.rs", lines(850, 0))];
        let (passed, log) = files(&within, &[cap("big.rs", Measure::Production, 1000)]);
        assert!(!passed);
        assert!(log.contains("remove the production line cap for big.rs: it has 850 lines"));

        let (passed, log) = files(&big, &[cap("gone.rs", Measure::Production, 1000)]);
        assert!(!passed);
        assert!(log.contains("remove the unused line-budget exception for gone.rs"));
    }

    #[test]
    fn the_ratchet_rejects_new_and_raised_caps_only() {
        let base = [cap("big.rs", Measure::Production, 1000)];
        assert!(ratchet(&[cap("big.rs", Measure::Production, 1000)], &base).0);
        assert!(ratchet(&[cap("big.rs", Measure::Production, 950)], &base).0);
        assert!(!ratchet(&[cap("big.rs", Measure::Production, 1010)], &base).0);
        assert!(!ratchet(&[cap("new.rs", Measure::Production, 950)], &base).0);
        assert!(!ratchet(&[cap("big.rs", Measure::Test, 1300)], &base).0);
        assert!(!ratchet(&[cap("big.rs", Measure::Production, 1000)], &[]).0);
    }

    #[test]
    fn the_ratchet_reads_a_split_base_and_fails_closed_on_a_bad_one() {
        let split =
            "const EXCEPTIONS: &[Cap<'static>] = &[\n    cap(\"a.rs\", Measure::Test, 1300),\n];\n";
        let (passed, log) = base_check(split, &[cap("a.rs", Measure::Test, 1300)]);
        assert!(passed, "{log}");
        let (passed, log) = base_check(split, &[cap("a.rs", Measure::Test, 1301)]);
        assert!(!passed);
        assert!(log.contains("raising the test line cap for a.rs from 1300 to 1301"));
        let (passed, log) = base_check(split, &[]);
        assert!(passed, "{log}");

        let garbled =
            "const EXCEPTIONS: &[Cap<'static>] = &[\n    cap(\"a.rs\", Measure::Huge, 1300),\n];\n";
        let (passed, log) = base_check(garbled, &[]);
        assert!(!passed);
        assert!(log.starts_with("ratchet failed at parse: "), "{log}");
        let (passed, log) = base_check("no table here", &[]);
        assert!(!passed);
        assert!(log.starts_with("ratchet failed at parse: "), "{log}");
    }

    #[test]
    fn the_ratchet_is_skipped_at_merge_base_outside_a_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Vec::new();
        assert!(check_against_base(dir.path(), EXCEPTIONS, &mut log).unwrap());
        assert!(
            String::from_utf8(log)
                .unwrap()
                .starts_with("ratchet skipped at merge-base: ")
        );
    }

    #[test]
    fn the_cap_table_reads_back_from_this_source() {
        let table = cap_table(include_str!("file_budget.rs")).unwrap();
        assert_eq!(parse_caps(table), Some(EXCEPTIONS.to_vec()));
    }
}
