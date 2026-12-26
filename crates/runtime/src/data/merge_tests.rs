use std::cell::Cell;
use std::convert::Infallible;

use super::super::TradeKind;
use super::*;

const AT: u64 = 1_700_000_000;
const PARTNERS: [Option<&str>; 3] = [None, Some("Ana"), Some("Ben")];

thread_local!(static NEXT: Cell<u128> = const { Cell::new(1 << 100) });

/// Unlike every other id in these tests.
fn random() -> Result<String, Infallible> {
    let next = NEXT.get() + 1;
    NEXT.set(next);
    Ok(format!("{next:032x}"))
}

fn native(uptime: u64) -> String {
    format!("trade:1699990000:{uptime}")
}

fn random_id(prefix: &str, n: u128) -> String {
    format!("{prefix}{n:032x}")
}

fn trade(id: impl Into<String>, partner: Option<&str>) -> Trade {
    let id = id.into();
    let source = if id.starts_with("manual:") {
        "manual"
    } else {
        "EE.log"
    };
    Trade {
        id,
        at: AT,
        kind: TradeKind::Sale,
        item: "Item".into(),
        quantity: 1,
        platinum: 10,
        partner: partner.map(str::to_owned),
        source: source.into(),
        category: "Mod".into(),
    }
}

fn relic(id: impl Into<String>, at: u64) -> RelicOpening {
    RelicOpening { id: id.into(), at }
}

#[test]
fn legacy_keys_follow_merge_assignment_order() {
    let stored = Stored {
        trades: vec![
            trade("old-trade-a", None),
            trade(native(1), None),
            trade("old-trade-b", None),
        ],
        relics: vec![relic("old-relic", AT), relic("relic:1:2", AT)],
        ..Default::default()
    };
    assert_eq!(
        stored.legacy_keys().collect::<Vec<_>>(),
        vec![
            (b"trade".as_slice(), "old-trade-a"),
            (b"trade".as_slice(), "old-trade-b"),
            (b"relic".as_slice(), "old-relic")
        ]
    );
    let mut count = 0;
    let plan = merge(stored, History::default(), || {
        count += 1;
        Ok::<_, Infallible>(format!("{count:032x}"))
    })
    .unwrap();
    assert_eq!(count, 3);
    assert_eq!(plan.trades.len(), 2);
    assert_eq!(plan.relics.len(), 1);
}

fn balance(at: u64, platinum: Option<u64>, credits: Option<u64>) -> BalanceSample {
    BalanceSample {
        at,
        platinum,
        credits,
        ..Default::default()
    }
}

fn trades(rows: impl Into<Vec<Trade>>) -> History {
    History {
        trades: rows.into(),
        ..Default::default()
    }
}

/// What the store does with a plan.
fn save(stored: &mut Stored, plan: Plan) {
    fn events<T: Event>(rows: &mut Vec<T>, changes: Vec<EventChange<T>>) {
        for EventChange { replaces, event } in changes {
            match replaces {
                Some(key) => *rows.iter_mut().find(|row| row.id() == key).unwrap() = event,
                None => {
                    assert!(rows.iter().all(|row| row.id() != event.id()));
                    rows.push(event);
                }
            }
        }
        rows.sort_by(|a, b| order(a).cmp(&order(b)));
    }
    events(&mut stored.trades, plan.trades);
    events(&mut stored.relics, plan.relics);
    for BalanceChange { revision, sample } in plan.balances {
        match revision {
            Some(key) => {
                let row = stored.balances.iter_mut().find(|(row, _)| *row == key);
                row.unwrap().1 = sample;
            }
            None => {
                let revision = -1 - stored.balances.len() as i64;
                stored.balances.push((revision, sample));
            }
        }
    }
    stored.balances.sort_by_key(|(_, sample)| sample.at);
}

fn import(stored: &mut Stored, incoming: History) -> ImportReport {
    let plan = merge(stored.clone(), incoming, random).unwrap();
    let report = plan.report;
    save(stored, plan);
    report
}

fn stored(history: History) -> Stored {
    let mut stored = Stored::default();
    import(&mut stored, history);
    stored
}

fn exported(stored: &Stored) -> History {
    History {
        trades: stored.trades.clone(),
        relics: stored.relics.clone(),
        balances: stored.balances.iter().map(|(_, s)| s.clone()).collect(),
    }
}

fn counts(added: usize, already_present: usize, updated: usize) -> MergeCounts {
    MergeCounts {
        added,
        already_present,
        updated,
        not_kept: 0,
        evicted: 0,
    }
}

#[test]
fn two_computers_end_up_with_the_same_history() {
    let mut a = stored(History {
        trades: vec![
            trade(native(1), Some("Ana")),
            trade(random_id("manual:", 2), None),
            trade(random_id("import:", 9), Some("Ben")),
        ],
        relics: vec![relic("relic:1:1", AT), relic("relic:1:2", AT)],
        balances: vec![balance(AT, Some(1), None), balance(AT + 5, Some(2), None)],
    });
    let mut b = stored(History {
        trades: vec![
            trade(native(2), Some("Ben")),
            trade(random_id("manual:", 1), Some("Ana")),
            trade(random_id("import:", 8), None),
        ],
        relics: vec![
            relic(random_id("import-relic:", 3), AT),
            relic("relic:9:9", AT + 1),
        ],
        balances: vec![balance(AT, None, Some(7)), balance(AT + 9, Some(3), None)],
    });
    import(&mut b, exported(&a));
    import(&mut a, exported(&b));
    assert!(exported(&a) == exported(&b));
    assert_eq!(a.balances.len(), 3);
    assert_eq!(a.relics.len(), 3);
    for (to, from) in [(&mut a.clone(), &b), (&mut b.clone(), &a)] {
        let report = import(to, exported(from));
        assert!(!report.changed(), "{report:?}");
        assert_eq!(report.trades.already_present, from.trades.len());
    }
}

/// The matching decision for every pair of id classes and partners, seen through its effect.
#[test]
fn a_pair_matches_unless_both_have_distinct_permanent_ids_or_partners_differ() {
    let ids = |n: u128| {
        [
            native(n as u64),
            random_id("import:", n),
            String::new(),
            random_id("manual:", n),
        ]
    };
    for (stored_class, stored_id) in ids(1).into_iter().enumerate() {
        // A stored row always has an id by now; 0.4.13 rows without one are covered below.
        if stored_id.is_empty() {
            continue;
        }
        for (class, id) in ids(2).into_iter().enumerate() {
            for stored_partner in PARTNERS {
                for partner in PARTNERS {
                    let mut to = stored(trades([trade(&stored_id, stored_partner)]));
                    let report = import(&mut to, trades([trade(&id, partner)])).trades;
                    let same_event = (class == 3) == (stored_class == 3)
                        && !(class == 0 && stored_class == 0)
                        && !(class == 3 && stored_class == 3)
                        && (stored_partner == partner
                            || stored_partner.is_none()
                            || partner.is_none());
                    let case = format!("{stored_id} {stored_partner:?}, {id:?} {partner:?}");
                    if !same_event {
                        assert_eq!(report, counts(1, 0, 0), "{case}");
                        continue;
                    }
                    assert_eq!(report.added, 0, "{case}");
                    assert_eq!(to.trades.len(), 1, "{case}");
                    assert_eq!(
                        to.trades[0].partner.as_deref(),
                        stored_partner.or(partner),
                        "{case}"
                    );
                    let takes_id = class == 0;
                    assert_eq!(to.trades[0].id == id, takes_id, "{case}");
                }
            }
        }
    }
}

#[test]
fn independent_manual_ids_stay_distinct_and_legacy_rows_match_on_reimport() {
    let first = trade(random_id("manual:", 1), None);
    let second = trade(random_id("manual:", 2), None);
    let mut a = stored(trades([first.clone()]));
    let mut b = stored(trades([second.clone()]));
    assert_eq!(import(&mut b, exported(&a)).trades.added, 1);
    import(&mut a, exported(&b));
    assert_eq!(a.trades.len(), 2);
    assert!(exported(&a) == exported(&b));
    assert!(!import(&mut a, exported(&b)).changed());
    let mut legacy = first.clone();
    legacy.id.clear();
    assert_eq!(
        import(&mut a, trades([legacy.clone()]))
            .trades
            .already_present,
        1
    );
    assert_eq!(import(&mut a, trades([legacy])).trades.already_present, 1);
    assert_eq!(a.trades.len(), 2);
}

#[test]
fn an_exact_partner_is_matched_before_a_missing_one() {
    let mut to = stored(trades([
        trade(random_id("import:", 1), None),
        trade(random_id("import:", 2), Some("Ana")),
    ]));
    let report = import(
        &mut to,
        trades([trade(native(1), Some("Ana")), trade(native(2), Some("Ben"))]),
    );
    assert_eq!(report.trades, counts(0, 0, 2));
    let rows: Vec<_> = to
        .trades
        .iter()
        .map(|row| (row.id.clone(), row.partner.as_deref()))
        .collect();
    assert_eq!(rows, [(native(1), Some("Ana")), (native(2), Some("Ben"))]);
}

#[test]
fn one_stored_row_answers_for_one_incoming_row() {
    let mut to = stored(trades([trade(random_id("import:", 1), Some("Ana"))]));
    // The same facts named and unnamed in one file are two events.
    let file = trades([trade("", None), trade("", Some("Ana"))]);
    assert_eq!(import(&mut to, file.clone()).trades, counts(1, 1, 0));
    assert_eq!(import(&mut to, file).trades, counts(0, 2, 0));
    assert_eq!(to.trades.len(), 2);
}

#[test]
fn identical_manual_trades_stay_separate() {
    let entered = trade("manual:", None);
    let mut a = Stored::default();
    for _ in 0..2 {
        let plan = add_manual(a.clone(), entered.clone(), random).unwrap();
        save(&mut a, plan);
    }
    assert_ne!(a.trades[0].id, a.trades[1].id);
    let mut b = Stored::default();
    assert_eq!(import(&mut b, exported(&a)).trades, counts(2, 0, 0));
    assert_eq!(import(&mut b, exported(&a)).trades, counts(0, 2, 0));
}

#[test]
fn old_keys_are_replaced_once() {
    let mut old = trade(native(1), Some("Ana"));
    old.id = r#"import:0:{"partner":"Ana"}"#.into();
    let mut manual = trade("manual:", Some("Ana"));
    manual.id = r#"manual:{"partner":"Ana"}"#.into();
    let mut stored = Stored {
        trades: vec![old, manual, trade(native(2), None)],
        relics: vec![
            relic(format!("import-relic:{AT}:0"), AT),
            relic("relic:1:2", AT),
        ],
        balances: vec![],
    };
    assert!(stored.has_old_keys());
    let report = import(&mut stored, History::default());
    assert!(!report.changed(), "a new key is not an imported change");
    assert!(!stored.has_old_keys());
    let ids = |stored: &Stored| -> Vec<String> {
        let trades = stored.trades.iter().map(|row| row.id.clone());
        trades
            .chain(stored.relics.iter().map(|row| row.id.clone()))
            .collect()
    };
    let first = ids(&stored);
    assert!(first.iter().all(|id| !id.contains("Ana")));
    assert!(first.contains(&native(2)) && first.contains(&"relic:1:2".into()));
    let plan = merge(stored.clone(), History::default(), random).unwrap();
    assert!(plan.trades.is_empty() && plan.relics.is_empty());
}

#[test]
fn a_logged_event_takes_over_its_0_4_13_copy() {
    let mut stored = Stored {
        trades: vec![trade(r#"import:0:{"at":1}"#, None)],
        relics: vec![relic(format!("import-relic:{AT}:0"), AT)],
        balances: vec![],
    };
    let logged = History {
        trades: vec![trade(native(1), Some("Ana"))],
        relics: vec![relic("relic:1:1", AT)],
        balances: vec![],
    };
    let report = import(&mut stored, logged.clone());
    assert_eq!(report.trades, counts(0, 0, 1));
    assert_eq!(report.relics, counts(0, 0, 1));
    assert!(exported(&stored) == logged);
}

#[test]
fn a_file_without_ids_adds_its_rows_once() {
    let file = History {
        trades: vec![trade("", None), trade("", None), trade("", Some("Ana"))],
        relics: vec![relic("", AT), relic("", AT), relic("", AT + 1)],
        balances: vec![balance(AT, Some(1), None)],
    };
    let mut to = Stored::default();
    let report = import(&mut to, file.clone());
    assert_eq!(report.trades, counts(3, 0, 0));
    assert_eq!(report.relics, counts(3, 0, 0));
    assert!(!to.has_old_keys());
    assert!(!import(&mut to, file).changed());
}

#[test]
fn the_order_of_a_file_does_not_matter() {
    let to = stored(History {
        trades: vec![
            trade(random_id("import:", 1), None),
            trade(random_id("import:", 2), Some("Ana")),
            trade(native(1), None),
            trade(random_id("manual:", 5), Some("Ben")),
        ],
        relics: vec![relic(random_id("import-relic:", 1), AT)],
        balances: vec![(balance(AT, None, Some(1)))],
    });
    let mut file = History {
        trades: vec![
            trade(native(2), None),
            trade(native(3), Some("Ana")),
            trade(random_id("import:", 3), Some("Ben")),
            trade(random_id("import:", 4), None),
            // One id twice, as only an edited file has it.
            trade(random_id("import:", 4), Some("Ana")),
            trade(random_id("manual:", 6), None),
        ],
        relics: vec![relic("relic:1:1", AT), relic("relic:1:2", AT)],
        balances: vec![balance(AT, Some(1), None), balance(AT, Some(2), Some(3))],
    };
    let mut expected = to.clone();
    let report = import(&mut expected, file.clone());
    assert_eq!(expected.balances[0].1, balance(AT, Some(1), Some(1)));
    for _ in 0..file.trades.len() {
        file.trades.rotate_left(1);
        file.relics.reverse();
        file.balances.reverse();
        for reverse in [false, true] {
            let mut file = file.clone();
            if reverse {
                file.trades.reverse();
            }
            let mut result = to.clone();
            assert_eq!(import(&mut result, file), report);
            assert!(exported(&result) == exported(&expected));
        }
    }
}

/// Random small histories: whatever they hold, exchanging them twice settles.
#[test]
fn exchanges_settle_for_mixed_duplicates() {
    let mut state = 0x9e37_79b9_u64;
    let mut pick = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    for round in 0..2_000 {
        let mut side = |offset: u64| {
            let rows: Vec<_> = (0..pick(5))
                .map(|n| {
                    let n = offset + n;
                    let id = match pick(3) {
                        0 => native(n),
                        1 => random_id("import:", n.into()),
                        _ => random_id("manual:", n.into()),
                    };
                    trade(id, PARTNERS[pick(3) as usize])
                })
                .collect();
            Stored {
                trades: rows,
                ..Default::default()
            }
        };
        let (mut a, mut b) = (side(0), side(10));
        import(&mut b, exported(&a));
        import(&mut a, exported(&b));
        assert!(exported(&a) == exported(&b), "round {round}");
        assert!(!import(&mut a, exported(&b)).changed(), "round {round}");
    }
}

#[test]
fn a_balance_keeps_stored_values_and_gains_missing_ones() {
    let mut to = stored(History {
        balances: vec![balance(AT, Some(100), None)],
        ..Default::default()
    });
    let file = History {
        balances: vec![
            balance(AT, Some(999), Some(5)),
            balance(AT - 1, Some(50), None),
        ],
        ..Default::default()
    };
    assert_eq!(import(&mut to, file.clone()).balances, counts(1, 0, 1));
    assert_eq!(import(&mut to, file).balances, counts(0, 2, 0));
    let rows: Vec<_> = to.balances.into_iter().map(|(_, sample)| sample).collect();
    assert_eq!(
        rows,
        [
            balance(AT - 1, Some(50), None),
            balance(AT, Some(100), Some(5))
        ]
    );
}

#[test]
fn a_full_history_refuses_older_rows_and_takes_newer_ones() {
    let limit = MAX_ROWS as u64;
    let rows = |range: std::ops::Range<u64>| History {
        trades: vec![],
        relics: range
            .clone()
            .map(|n| relic(format!("relic:1:{n}"), AT + n))
            .collect(),
        balances: range.map(|n| balance(AT + n, Some(n), None)).collect(),
    };
    let not_kept = |added, not_kept| MergeCounts {
        added,
        not_kept,
        ..Default::default()
    };
    // One short of the limit, so that of two older rows only the newer one still fits.
    let to = stored(rows(10..10 + limit - 1));
    for (incoming, expected) in [
        (rows(8..10), not_kept(1, 1)),
        (
            rows(10 + limit..13 + limit),
            MergeCounts {
                evicted: 2,
                ..not_kept(3, 0)
            },
        ),
    ] {
        let plan = merge(to.clone(), incoming, random).unwrap();
        assert_eq!(plan.report.relics, expected);
        assert_eq!(plan.report.balances, expected);
        assert_eq!(plan.relics.len(), expected.added);
        assert_eq!(plan.balances.len(), expected.added);
    }
    let full = stored(rows(10..10 + limit));
    let report = merge(full, rows(0..10), random).unwrap().report;
    assert_eq!(report.relics, not_kept(0, 10));
    assert_eq!(report.balances, not_kept(0, 10));
    assert!(!report.changed());
}

#[test]
fn displaced_stored_rows_are_counted_separately() {
    let limit = MAX_ROWS as u64;
    let make_trade = |n: u64| {
        let mut row = trade(native(n), None);
        row.at = AT + n;
        row
    };
    let mut existing = stored(History {
        trades: (0..limit).map(make_trade).collect(),
        relics: (0..limit)
            .map(|n| relic(format!("relic:1:{n}"), AT + n))
            .collect(),
        balances: (0..limit).map(|n| balance(AT + n, Some(n), None)).collect(),
    });
    // Equal timestamps are distinct stored balance rows and consume separate capacity.
    existing.balances[1].1.at = existing.balances[0].1.at;
    let incoming = History {
        trades: vec![make_trade(limit + 1), make_trade(limit + 2)],
        relics: vec![
            relic("relic:2:1", AT + limit + 1),
            relic("relic:2:2", AT + limit + 2),
        ],
        balances: vec![
            balance(AT + limit + 1, Some(1), None),
            balance(AT + limit + 2, Some(2), None),
        ],
    };
    let plan = merge(existing, incoming, random).unwrap();
    assert_eq!(plan.report.trades.evicted, 2);
    assert_eq!(plan.report.relics.evicted, 2);
    assert_eq!(plan.report.balances.evicted, 2);
    assert_eq!(plan.report.relics.not_kept, 0);
    assert_eq!(plan.report.balances.not_kept, 0);
}
