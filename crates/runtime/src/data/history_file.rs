//! The exported history file: `{"format":"voidview-history","version":2,...}`.
//!
//! Version 0.4.13 wrote the three lists alone, with relics as bare times and no ids; those files
//! are still read. Errors name a list and a row, never what the row says.

use serde::Serialize;
use serde_json::{Map, Value};
use thiserror::Error;

use super::merge::{Event, History, MAX_ROWS, id_kind};
use super::{BalanceSample, DataSlice, RelicOpening, Trade, valid_time, valid_trade};

const FORMAT: &str = "voidview-history";
const VERSION: u64 = 2;

/// More than any export takes; check a file's size against this before reading it.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// A history that can be written to a file, or that was read from one and found valid.
#[derive(Clone, PartialEq)]
pub struct HistoryFile(History);

/// Why a file was refused. The text can be shown as it is.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum HistoryFileError {
    #[error("this is not a readable JSON file")]
    NotJson,
    #[error("this is not a Voidview history file")]
    NotHistory,
    #[error("this file was written by a newer version of Voidview; update Voidview here first")]
    NewerVersion,
    #[error("the file has more than {MAX_ROWS} {list}")]
    TooManyRows { list: &'static str },
    #[error("row {row} of {list} is not valid")]
    InvalidRow { list: &'static str, row: usize },
}

impl std::fmt::Debug for HistoryFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryFile")
            .field("trades", &self.0.trades.len())
            .field("relics", &self.0.relics.len())
            .field("balances", &self.0.balances.len())
            .finish()
    }
}

impl HistoryFile {
    /// Everything `slice` really recorded, with trade partners only when `partners` is set.
    pub fn from_slice(slice: &DataSlice, partners: bool) -> Self {
        let mut trades = slice.trades.clone();
        if !partners {
            for trade in &mut trades {
                trade.partner = None;
            }
        }
        Self(History {
            trades,
            relics: slice.relics.clone(),
            balances: slice
                .balances
                .iter()
                .filter(|sample| !sample.estimated)
                .cloned()
                .collect(),
        })
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        #[derive(Serialize)]
        struct TradeRow<'a> {
            id: &'a str,
            #[serde(flatten)]
            trade: &'a Trade,
        }
        #[derive(Serialize)]
        struct Document<'a> {
            format: &'a str,
            version: u64,
            trades: Vec<TradeRow<'a>>,
            relics: &'a [RelicOpening],
            balances: &'a [BalanceSample],
        }
        serde_json::to_string_pretty(&Document {
            format: FORMAT,
            version: VERSION,
            trades: self
                .0
                .trades
                .iter()
                .map(|trade| TradeRow {
                    id: &trade.id,
                    trade,
                })
                .collect(),
            relics: &self.0.relics,
            balances: &self.0.balances,
        })
    }

    pub fn parse(text: &str) -> Result<Self, HistoryFileError> {
        let root: Value = serde_json::from_str(text).map_err(|_| HistoryFileError::NotJson)?;
        let Value::Object(mut root) = root else {
            return Err(HistoryFileError::NotHistory);
        };
        let has_ids = match (root.get("format"), root.get("version")) {
            (None, None) => false,
            (Some(format), Some(version)) if format == FORMAT => match version.as_u64() {
                Some(VERSION) => true,
                Some(newer) if newer > VERSION => return Err(HistoryFileError::NewerVersion),
                _ => return Err(HistoryFileError::NotHistory),
            },
            _ => return Err(HistoryFileError::NotHistory),
        };
        // All three lists have to be there before any row is judged.
        let trades = list(&mut root, "trades")?;
        let relics = list(&mut root, "relics")?;
        let balances = list(&mut root, "balances")?;
        Ok(Self(History {
            trades: rows("trades", trades, |row| trade(row, has_ids))?,
            relics: rows("relics", relics, |row| relic(row, has_ids))?,
            balances: rows("balances", balances, |row| {
                serde_json::from_value(row)
                    .ok()
                    .filter(|sample: &BalanceSample| valid_time(sample.at))
            })?,
        }))
    }

    /// The rows, for example to say how many a file has.
    pub fn history(&self) -> &History {
        &self.0
    }

    pub fn into_history(self) -> History {
        self.0
    }
}

fn list(root: &mut Map<String, Value>, name: &'static str) -> Result<Vec<Value>, HistoryFileError> {
    match root.remove(name) {
        Some(Value::Array(rows)) if rows.len() > MAX_ROWS => {
            Err(HistoryFileError::TooManyRows { list: name })
        }
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(HistoryFileError::NotHistory),
    }
}

fn rows<T>(
    list: &'static str,
    rows: Vec<Value>,
    read: impl Fn(Value) -> Option<T>,
) -> Result<Vec<T>, HistoryFileError> {
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            read(row).ok_or(HistoryFileError::InvalidRow {
                list,
                row: index + 1,
            })
        })
        .collect()
}

fn trade(row: Value, has_ids: bool) -> Option<Trade> {
    let id = row.get("id").and_then(Value::as_str).map(str::to_owned);
    let mut trade: Trade = serde_json::from_value(row).ok()?;
    if has_ids {
        trade.id = id?;
    }
    (valid_trade(&trade) && has_expected_id(&trade, has_ids)).then_some(trade)
}

fn relic(row: Value, has_ids: bool) -> Option<RelicOpening> {
    let relic = if has_ids {
        serde_json::from_value(row).ok()?
    } else {
        RelicOpening {
            id: String::new(),
            at: row.as_u64()?,
        }
    };
    (valid_time(relic.at) && has_expected_id(&relic, has_ids)).then_some(relic)
}

/// The id also has to suit the row: a manual id on a logged trade would make it removable.
fn has_expected_id<T: Event>(event: &T, has_ids: bool) -> bool {
    id_kind(event).is_some() == has_ids
}

#[cfg(test)]
mod tests {
    use super::super::TradeKind;
    use super::*;

    const AT: u64 = 1_700_000_000;
    const HEX: &str = "0123456789abcdef0123456789abcdef";

    fn slice() -> DataSlice {
        let trade = |id: &str, source: &str| Trade {
            id: id.into(),
            at: AT,
            kind: TradeKind::Sale,
            item: "Item".into(),
            quantity: 1,
            platinum: 10,
            partner: Some("Private".into()),
            source: source.into(),
            category: "Mod".into(),
        };
        DataSlice {
            trades: vec![
                trade("trade:1699999900:100000", "EE.log"),
                trade(&format!("manual:{HEX}"), "manual"),
            ],
            relics: vec![RelicOpening {
                id: format!("import-relic:{HEX}"),
                at: AT,
            }],
            balances: vec![
                BalanceSample {
                    at: AT,
                    platinum: Some(5),
                    trades_remaining: Some(0),
                    ..Default::default()
                },
                BalanceSample {
                    at: AT + 1,
                    ducats: Some(7),
                    estimated: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn file(trades: &str, relics: &str, balances: &str) -> String {
        format!(
            r#"{{"format":"voidview-history","version":2,"trades":[{trades}],"relics":[{relics}],"balances":[{balances}]}}"#
        )
    }

    fn trade_row(id: &str, source: &str) -> String {
        format!(
            r#"{{"id":"{id}","at":{AT},"kind":"Sale","item":"Secret","quantity":1,"platinum":10,"partner":null,"source":"{source}","category":"Mod"}}"#
        )
    }

    #[test]
    fn a_written_file_reads_back_without_the_estimated_balance() {
        let slice = slice();
        let read =
            HistoryFile::parse(&HistoryFile::from_slice(&slice, true).to_json().unwrap()).unwrap();
        assert!(read.history().trades == slice.trades);
        assert!(read.history().relics == slice.relics);
        assert_eq!(read.history().balances, slice.balances[..1]);
        assert!(!format!("{read:?}").contains("Private"));
    }

    #[test]
    fn a_file_without_partners_names_none() {
        let json = HistoryFile::from_slice(&slice(), false).to_json().unwrap();
        assert!(!json.contains("Private"));
        assert_eq!(HistoryFile::parse(&json).unwrap().history().trades.len(), 2);
    }

    #[test]
    fn the_first_published_format_is_read_without_ids() {
        let text = format!(
            r#"{{"balances":[{{"at":{AT},"platinum":5}}],"relics":[{AT}],"trades":[{}]}}"#,
            trade_row("ignored", "manual")
        );
        let history = HistoryFile::parse(&text).unwrap().into_history();
        assert_eq!(history.trades[0].id, "");
        assert_eq!(
            (history.relics[0].id.as_str(), history.relics[0].at),
            ("", AT)
        );
        assert_eq!(history.balances[0].platinum, Some(5));
    }

    #[test]
    fn other_files_are_refused() {
        use HistoryFileError::{NewerVersion, NotHistory, NotJson};
        for (text, error) in [
            ("", NotJson),
            ("{", NotJson),
            ("[]", NotHistory),
            ("{}", NotHistory),
            (r#"{"name":"package","version":"1.0.0"}"#, NotHistory),
            (r#"{"trades":[],"relics":[]}"#, NotHistory),
            (r#"{"trades":[],"relics":[],"balances":{}}"#, NotHistory),
            (
                r#"{"version":2,"trades":[],"relics":[],"balances":[]}"#,
                NotHistory,
            ),
            (
                r#"{"format":"other","version":2,"trades":[],"relics":[],"balances":[]}"#,
                NotHistory,
            ),
            (
                r#"{"format":"voidview-history","version":1,"trades":[],"relics":[],"balances":[]}"#,
                NotHistory,
            ),
            (r#"{"format":"voidview-history","version":3}"#, NewerVersion),
        ] {
            assert_eq!(HistoryFile::parse(text).unwrap_err(), error, "{text}");
        }
        assert!(HistoryFile::parse(&file("", "", "")).is_ok());
    }

    #[test]
    fn an_invalid_row_is_named_by_list_and_number_only() {
        let good = trade_row("trade:1:2", "EE.log");
        let long = format!("trade:1:{}", "9".repeat(40));
        let manual = format!("manual:{HEX}");
        for bad in [
            trade_row("", "EE.log"),
            trade_row("manual:Secret", "manual"),
            trade_row(&manual, "EE.log"),
            trade_row("trade:1:2", "manual"),
            trade_row("relic:1:2", "EE.log"),
            trade_row("trade:01:2", "EE.log"),
            trade_row("import:0:Secret", "EE.log"),
            trade_row(&long, "EE.log"),
            good.replace("\"platinum\":10", "\"platinum\":0"),
            good.replace("Sale", "Secret"),
            good.replace("\"id\":\"trade:1:2\",", ""),
            "7".into(),
        ] {
            let error = HistoryFile::parse(&file(&format!("{good},{bad}"), "", "")).unwrap_err();
            let expected = HistoryFileError::InvalidRow {
                list: "trades",
                row: 2,
            };
            assert_eq!(error, expected, "{bad}");
            assert!(!error.to_string().contains("Secret"));
        }
        for (text, list) in [
            (file("", "1700000000", ""), "relics"),
            (file("", r#"{"id":"relic:1:2","at":5}"#, ""), "relics"),
            (file("", "", r#"{"platinum":5}"#), "balances"),
            (
                file("", "", r#"{"at":1700000000,"platinum":-5}"#),
                "balances",
            ),
        ] {
            assert_eq!(
                HistoryFile::parse(&text).unwrap_err(),
                HistoryFileError::InvalidRow { list, row: 1 }
            );
        }
    }

    #[test]
    fn a_list_may_be_full_but_not_longer() {
        let text = |rows: usize| {
            let relics = vec![AT.to_string(); rows].join(",");
            format!(r#"{{"trades":[],"relics":[{relics}],"balances":[]}}"#)
        };
        assert!(HistoryFile::parse(&text(MAX_ROWS)).is_ok());
        assert_eq!(
            HistoryFile::parse(&text(MAX_ROWS + 1)).unwrap_err(),
            HistoryFileError::TooManyRows { list: "relics" }
        );
    }
}
