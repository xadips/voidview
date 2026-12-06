use warframe_acquisition::{PriceDumpError, PriceTable};

/// A trimmed copy of the real dump's shape: keyed by English name, one record per order type.
const DUMP: &str = r#"{
    "Mirage Prime Systems Blueprint": [
        {"order_type":"closed","median":18.0,"volume":4},
        {"order_type":"sell","median":20.0,"min_price":10,"volume":1127},
        {"order_type":"buy","median":12.0,"volume":172}
    ],
    "Axi A1 Relic": [
        {"order_type":"sell","median":20.0,"volume":30}
    ],
    "Serration": [
        {"order_type":"sell","median":50.0,"volume":12}
    ],
    "Zephyr Prime Chassis Blueprint": [
        {"order_type":"sell","median":27.5,"volume":9}
    ],
    "Bottomless Pit": [
        {"order_type":"buy","median":3.0,"volume":2}
    ]
}"#;

fn table() -> PriceTable {
    PriceTable::from_dump_json(DUMP.as_bytes(), "2026-07-27").expect("fixture parses")
}

/// Download, fold in what has already been checked, store: the three steps the startup path
/// takes. It composes them here because these tests have no runtime lock to straddle; production
/// keeps them apart on purpose, and
/// `the_startup_refresh_must_adopt_from_the_current_table_not_a_pre_download_snapshot` says why.
fn refresh(
    cache: &CollectionPriceCache,
    source: &dyn CollectionPriceSource,
    now_unix: u64,
    previous: Option<&PriceTable>,
) -> Result<PriceTable, PriceDumpError> {
    let mut table = latest_dump(source, now_unix)?;
    if let Some(previous) = previous {
        table.adopt(previous);
    }
    cache.store_table(&table)?;
    Ok(table)
}

#[test]
fn a_sell_median_becomes_the_price() {
    assert_eq!(table().price_for("Serration"), Some(50));
}

#[test]
fn an_item_priced_once_per_subtype_takes_the_cheapest() {
    let dump = r#"{"Tromyzon": [
        {"order_type":"sell","median":10.0,"volume":30},
        {"order_type":"buy","median":1.0,"volume":4},
        {"order_type":"sell","median":2.0,"volume":18}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-27").expect("fixture parses");

    assert_eq!(table.price_for("Tromyzon"), Some(2));
}

#[test]
fn built_equipment_is_not_priced_from_its_blueprint_listing() {
    let dump = r#"{
        "Ash Prime Blueprint": [{"order_type":"sell","median":14.0,"volume":22}],
        "Ash Prime Set": [{"order_type":"sell","median":110.0,"volume":8}]
    }"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-27").expect("fixture parses");

    assert_eq!(table.price_for("Ash Prime"), None);
    assert_eq!(table.market_name("Ash Prime"), None);
    assert_eq!(
        table.price_for("Ash Prime Blueprint"),
        Some(14),
        "the part the player can actually sell keeps its price"
    );
}

#[test]
fn a_blueprint_resolves_to_a_listing_without_the_suffix() {
    let dump = r#"{"Forma": [{"order_type":"sell","median":8.0,"volume":3}]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-27").unwrap();
    assert_eq!(table.price_for("Forma Blueprint"), Some(8));
}

#[test]
fn mastery_retains_only_recent_bulk_prices_for_exact_names() {
    let today = time::Date::from_calendar_date(2026, time::Month::November, 28).unwrap();
    let date = |days| (today - time::Duration::days(days)).to_string();
    let mut previous = PriceTable::from_dump_json(
        br#"{
            "Afuris Prime Barrel": [{"order_type":"sell","median":6}],
            "Citrine Prime Neuroptics Blueprint": [{"order_type":"sell","median":25}],
            "Lith A1 Relic": [{"order_type":"closed","median":3,"volume":4}]
        }"#,
        &date(7),
    )
    .unwrap();
    previous.insert_checked("Only Live", 42);
    previous.insert_checked("Citrine Prime Neuroptics Blueprint", 99);
    let mut next = PriceTable::from_dump_json(
        br#"{"Afuris Prime Barrel": [{"order_type":"sell","median":9}]}"#,
        &date(0),
    )
    .unwrap();
    next.adopt(&previous);
    assert_eq!(next.mastery_price_for("Afuris Prime Barrel"), Some(9));
    assert_eq!(
        next.mastery_price_for("Citrine Prime Neuroptics Blueprint"),
        Some(25)
    );
    assert_eq!(next.mastery_price_for("Citrine Prime Neuroptics"), None);
    assert_eq!(next.mastery_price_for("Only Live"), None);
    assert_eq!(next.mastery_price_for("Lith A1 Relic"), None);
    assert_eq!(next.price_for("Citrine Prime Neuroptics Blueprint"), None);
    assert_eq!(
        next.exact_price_for("Citrine Prime Neuroptics Blueprint"),
        None
    );

    let restored: PriceTable = serde_json::from_slice(&serde_json::to_vec(&next).unwrap()).unwrap();
    assert_eq!(
        restored.mastery_price_for("Citrine Prime Neuroptics Blueprint"),
        Some(25)
    );
    let directory = tempfile::tempdir().unwrap();
    let cache = CollectionPriceCache::new(directory.path());
    cache.store_table(&next).unwrap();
    assert_eq!(
        cache
            .load_cached()
            .unwrap()
            .mastery_price_for("Citrine Prime Neuroptics Blueprint"),
        Some(25)
    );
    let mut legacy = serde_json::to_value(&previous).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("carried_mastery_prices");
    let legacy: PriceTable = serde_json::from_value(legacy).unwrap();
    assert_eq!(legacy.mastery_price_for("Afuris Prime Barrel"), Some(6));

    let mut after_limit = PriceTable::from_dump_json(b"{}", &date(-1)).unwrap();
    after_limit.adopt(&restored);
    assert_eq!(
        after_limit.mastery_price_for("Citrine Prime Neuroptics Blueprint"),
        None
    );
    assert_eq!(
        after_limit.mastery_price_for("Afuris Prime Barrel"),
        Some(9)
    );
}

#[test]
fn mastery_refuses_expired_future_and_malformed_fallback_dates() {
    let today = time::Date::from_calendar_date(2026, time::Month::November, 28).unwrap();
    let date = |days| (today - time::Duration::days(days)).to_string();
    for old_date in [date(8), date(-1), "invalid".to_owned()] {
        let previous = PriceTable::from_dump_json(
            br#"{"Part Blueprint": [{"order_type":"sell","median":10}]}"#,
            &old_date,
        )
        .unwrap();
        let mut current = PriceTable::from_dump_json(b"{}", &date(0)).unwrap();
        current.adopt(&previous);
        assert_eq!(
            current.mastery_price_for("Part Blueprint"),
            None,
            "{old_date}"
        );
    }
}

#[test]
fn a_relic_is_not_priced_from_the_dumps_asking_price() {
    let table = table();
    assert_eq!(table.price_for("Axi A1 Radiant"), None);
    assert_eq!(table.price_for("Axi A1 Relic"), None);
}

#[test]
fn a_relic_that_traded_is_priced_from_the_closed_statistics() {
    let dump = r#"{"Lith T11 Relic": [
        {"order_type":"closed","median":4.5,"subtype":"intact","volume":561},
        {"order_type":"closed","median":6.0,"subtype":"radiant","volume":152},
        {"order_type":"sell","median":30.0,"subtype":"intact","volume":847}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table.price_for("Lith T11 Intact"),
        Some(5),
        "the traded price, not the 30p six-pack ask"
    );
    assert_eq!(table.price_for("Lith T11 Radiant"), Some(6));
    assert!(
        !table.has_checked_price("Lith T11 Relic"),
        "a dump price is not a live check, however good it is"
    );
    assert!(
        table.market_name("Lith T11 Intact").is_some(),
        "and the name still resolves, so a page refresh can still improve on it"
    );
}

#[test]
fn a_tier_that_did_not_trade_falls_back_to_the_intact_one() {
    let dump = r#"{"Lith T11 Relic": [
        {"order_type":"closed","median":4.5,"subtype":"intact","volume":561}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(table.price_for("Lith T11 Flawless"), Some(5));
}

#[test]
fn a_closed_price_on_too_few_trades_is_refused() {
    let dump = r#"{
        "Lith T11 Relic": [{"order_type":"closed","median":90.0,"subtype":"intact","volume":2}],
        "Vitality": [
            {"order_type":"closed","median":115.0,"volume":2},
            {"order_type":"sell","median":1.0,"volume":300}
        ]
    }"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(table.price_for("Lith T11 Intact"), None);
    assert_eq!(
        table.price_for("Vitality"),
        Some(1),
        "an item with an ask falls back to it rather than quoting two trades"
    );
}

#[test]
fn a_closed_price_above_its_own_ask_loses_to_it() {
    let dump = r#"{"Vitality": [
        {"order_type":"closed","median":115.0,"mod_rank":0,"volume":4},
        {"order_type":"sell","median":1.0,"mod_rank":0,"volume":3186},
        {"order_type":"closed","median":27.0,"mod_rank":10,"volume":1},
        {"order_type":"sell","median":35.0,"mod_rank":10,"volume":4809}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table
            .ranked_price_for("Vitality", Some(0), Some(false))
            .platinum,
        Some(1),
        "four trades do not outweigh three thousand listings"
    );
    assert_eq!(
        table
            .ranked_price_for("Vitality", Some(10), Some(true))
            .platinum,
        Some(35),
        "and the maxed row keeps its own ask rather than the unranked mess"
    );
}

#[test]
fn a_closed_price_at_one_rank_does_not_price_another() {
    let dump = r#"{"Serration": [
        {"order_type":"closed","median":20.0,"mod_rank":10,"volume":14},
        {"order_type":"sell","median":49.0,"mod_rank":10,"volume":1346},
        {"order_type":"sell","median":3.0,"mod_rank":0,"volume":1540}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table
            .ranked_price_for("Serration", Some(0), Some(false))
            .platinum,
        Some(3),
        "an unranked copy keeps its own rank's ask; the rank-10 trade is not its price"
    );
    assert_eq!(
        table
            .ranked_price_for("Serration", Some(10), Some(true))
            .platinum,
        Some(20),
        "the maxed copy takes the maxed trade over the maxed ask"
    );
}

#[test]
fn a_rank_only_quote_does_not_price_an_unranked_copy() {
    let dump = r#"{"Scan Matter": [
        {"order_type":"sell","median":240.0,"mod_rank":3,"volume":17}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table
            .ranked_price_for("Scan Matter", Some(0), Some(false))
            .platinum,
        None,
        "nothing in the dump says what an unranked copy goes for, and the rank-3 ask does not"
    );
    assert_eq!(
        table
            .ranked_price_for("Scan Matter", Some(3), Some(true))
            .platinum,
        Some(240),
        "the maxed copy is the one the quote is for"
    );
    assert_eq!(
        table.market_name("Scan Matter").as_deref(),
        Some("Scan Matter"),
        "the name still resolves, so the page refresh can ask what the unranked copy is worth"
    );
}

#[test]
fn a_relic_still_resolves_to_its_market_name() {
    assert_eq!(
        table().market_name("Axi A1 Radiant"),
        Some("Axi A1 Relic (Radiant)".to_owned())
    );
}

#[test]
fn a_checked_relic_price_is_served_like_any_other() {
    let mut table = table();
    table.insert_checked("Axi A1 Relic (Radiant)", 17);
    assert_eq!(table.price_for("Axi A1 Radiant"), Some(17));
    assert_eq!(table.price_for("Axi A1 Relic (Radiant)"), Some(17));
}

#[test]
fn every_refinement_tier_resolves_to_its_own_subtype() {
    for (name, expected) in [
        ("Axi A1 Intact", "Axi A1 Relic"),
        ("Axi A1 Exceptional", "Axi A1 Relic (Exceptional)"),
        ("Axi A1 Flawless", "Axi A1 Relic (Flawless)"),
        ("Axi A1 Radiant", "Axi A1 Relic (Radiant)"),
    ] {
        assert_eq!(
            table().market_name(name),
            Some(expected.to_owned()),
            "for {name}"
        );
    }
}

#[test]
fn a_checked_tier_does_not_price_a_different_tier() {
    let mut table = table();
    table.insert_checked("Axi A1 Relic (Radiant)", 17);
    assert_eq!(table.price_for("Axi A1 Radiant"), Some(17));
    assert_eq!(table.price_for("Axi A1 Intact"), None);
}

#[test]
fn a_refined_relic_falls_back_to_the_intact_listing() {
    let mut table = table();
    table.insert_checked("Axi A1 Relic", 11);
    for name in ["Axi A1 Exceptional", "Axi A1 Flawless", "Axi A1 Radiant"] {
        assert_eq!(table.price_for(name), Some(11), "for {name}");
        assert!(
            table.has_checked_price(&table.market_name(name).expect("resolves")),
            "a borrowed intact price is still a checked price, not a dump price, for {name}"
        );
        assert!(
            !table.has_been_checked(&table.market_name(name).expect("resolves")),
            "the sweep must still ask about {name} itself"
        );
    }
}

#[test]
fn an_exact_relic_quote_does_not_inherit_the_base_listings_live_status() {
    let traded = br#"{"Axi A1 Relic": [
        {"order_type":"closed","median":13.0,"subtype":"radiant","volume":8}
    ]}"#;
    let mut previous = PriceTable::from_dump_json(traded, "2026-07-29").unwrap();
    let mut carried = PriceTable::from_dump_json(b"{}", "2026-07-30").unwrap();
    carried.adopt(&previous);

    let tier = "Axi A1 Relic (Radiant)";
    for table in [&mut previous, &mut carried] {
        table.insert_checked("Axi A1 Relic", 11);
        assert_eq!(table.price_for(tier), Some(13));
        assert!(!table.has_checked_price(tier));
        table.insert_checked(tier, 17);
        assert_eq!(table.price_for(tier), Some(17));
        assert!(table.has_checked_price(tier));
    }
}

#[test]
fn a_non_relic_is_still_priced_from_the_dump() {
    assert_eq!(table().price_for("Serration"), Some(50));
}

#[test]
fn a_median_is_rounded_to_whole_platinum() {
    assert_eq!(
        table().price_for("Zephyr Prime Chassis Blueprint"),
        Some(28)
    );
}

#[test]
fn an_item_with_no_sell_listing_has_no_price() {
    assert_eq!(table().price_for("Bottomless Pit"), None);
}

#[test]
fn an_unknown_name_has_no_price() {
    assert_eq!(table().price_for("Not An Item"), None);
}

#[test]
fn the_table_reports_what_it_parsed() {
    let table = table();
    assert_eq!(table.dump_date(), "2026-07-27");
    assert_eq!(
        table.len(),
        3,
        "the buy-only item is not a price, and the relic is priced separately"
    );
}

#[test]
fn resolution_yields_the_market_name_the_live_lookup_needs() {
    let table = table();
    assert_eq!(
        table.market_name("Axi A1 Radiant"),
        Some("Axi A1 Relic (Radiant)".to_owned())
    );
    assert_eq!(
        table.market_name("Mirage Prime Systems Blueprint"),
        Some("Mirage Prime Systems Blueprint".to_owned())
    );
    assert_eq!(table.market_name("Serration"), Some("Serration".to_owned()));
    assert_eq!(table.market_name("Not An Item"), None);
}

/// The dump quotes a rankable listing twice and no more: rank 0 and the ceiling. Measured on the
/// 2026-07-29 dump, 1,512 of 1,514 rankable names carry exactly those two.
const RANKED_DUMP: &str = r#"{
    "Serration": [
        {"order_type":"sell","median":48.0,"mod_rank":10,"volume":40},
        {"order_type":"sell","median":3.0,"mod_rank":0,"volume":300},
        {"order_type":"buy","median":15.0,"mod_rank":10,"volume":12}
    ],
    "Arcane Reaper": [
        {"order_type":"sell","median":400.0,"mod_rank":5,"volume":8},
        {"order_type":"sell","median":15.0,"mod_rank":0,"volume":60}
    ],
    "Mirage Prime Systems Blueprint": [
        {"order_type":"sell","median":20.0,"volume":1127}
    ]
}"#;

fn ranked_table() -> PriceTable {
    PriceTable::from_dump_json(RANKED_DUMP.as_bytes(), "2026-07-29").expect("fixture parses")
}

#[test]
fn an_unranked_copy_takes_the_rank_zero_price() {
    let priced = ranked_table().ranked_price_for("Arcane Reaper", None, None);

    assert_eq!(priced.platinum, Some(15));
    assert_eq!(priced.ceiling, None, "there is nothing to bound");
}

#[test]
fn a_fully_ranked_copy_takes_the_maxed_price() {
    let priced = ranked_table().ranked_price_for("Serration", Some(10), Some(true));

    assert_eq!(priced.platinum, Some(48));
    assert_eq!(priced.ceiling, None, "the ceiling is this copy's own price");
}

#[test]
fn a_part_ranked_copy_is_bounded_rather_than_priced() {
    let priced = ranked_table().ranked_price_for("Serration", Some(7), Some(false));

    assert_eq!(priced.platinum, Some(3));
    assert_eq!(priced.ceiling, Some(48));
}

#[test]
fn a_ranked_copy_with_no_known_ceiling_is_bounded_too() {
    let priced = ranked_table().ranked_price_for("Serration", Some(3), None);

    assert_eq!(priced.platinum, Some(3));
    assert_eq!(priced.ceiling, Some(48));
}

#[test]
fn an_unrankable_item_has_no_maxed_quote() {
    let priced = ranked_table().ranked_price_for("Mirage Prime Systems Blueprint", Some(3), None);

    assert_eq!(priced.platinum, Some(20));
    assert_eq!(priced.ceiling, None);
}

#[test]
fn a_malformed_dump_is_rejected_whole() {
    let truncated = &DUMP.as_bytes()[..DUMP.len() / 2];
    assert!(matches!(
        PriceTable::from_dump_json(truncated, "2026-07-27"),
        Err(PriceDumpError::Malformed)
    ));
}

use std::{cell::RefCell, collections::HashMap as Map};
use warframe_acquisition::{
    CollectionPriceSource, PriceFetch, civil_date, dump_is_current, latest_dump,
};

struct FakeDumps {
    available: Map<String, String>,
    asked: RefCell<Vec<String>>,
}

impl FakeDumps {
    fn new(available: &[(&str, &str)]) -> Self {
        Self {
            available: available
                .iter()
                .map(|(date, body)| ((*date).to_owned(), (*body).to_owned()))
                .collect(),
            asked: RefCell::new(Vec::new()),
        }
    }
}

impl CollectionPriceSource for FakeDumps {
    fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch> {
        self.asked.borrow_mut().push(date.to_owned());
        self.available
            .get(date)
            .map(|body| body.as_bytes().to_vec())
            .ok_or(PriceFetch::Missing)
    }
}

/// 2026-07-29T00:00:00Z. The dumps lag: on that day the newest was dated the 27th.
const TODAY: u64 = 1_785_283_200;

#[test]
fn a_unix_time_becomes_the_dump_date_the_url_needs() {
    assert_eq!(civil_date(0), "1970-01-01");
    assert_eq!(civil_date(TODAY), "2026-07-29");
}

#[test]
fn the_newest_available_dump_is_found_by_walking_back() {
    let source = FakeDumps::new(&[("2026-07-27", DUMP)]);

    let table = latest_dump(&source, TODAY).expect("an older dump is still a dump");

    assert_eq!(table.dump_date(), "2026-07-27");
    assert_eq!(
        source.asked.borrow().as_slice(),
        ["2026-07-29", "2026-07-28", "2026-07-27"],
        "each day is tried once, newest first"
    );
}

#[test]
fn the_newest_dump_wins_when_several_exist() {
    let source = FakeDumps::new(&[("2026-07-28", DUMP), ("2026-07-27", DUMP)]);

    assert_eq!(
        latest_dump(&source, TODAY).unwrap().dump_date(),
        "2026-07-28"
    );
}

#[test]
fn the_walk_back_gives_up_rather_than_searching_forever() {
    let source = FakeDumps::new(&[]);

    assert!(latest_dump(&source, TODAY).is_err());
    assert_eq!(source.asked.borrow().len(), 6, "today plus five days back");
}

#[test]
fn a_dump_with_no_prices_is_not_accepted() {
    let source = FakeDumps::new(&[("2026-07-29", "{}")]);

    assert!(latest_dump(&source, TODAY).is_err());
}

#[test]
fn a_dump_from_today_or_yesterday_is_not_downloaded_again() {
    assert!(
        dump_is_current("2026-07-29", TODAY),
        "today's dump is as new as it gets"
    );
    assert!(
        dump_is_current("2026-07-28", TODAY),
        "the feed lagged two days when this was measured, so yesterday's may be the newest there is"
    );
    assert!(
        !dump_is_current("2026-07-27", TODAY),
        "older than yesterday is worth one request to check"
    );
    assert!(!dump_is_current("", TODAY), "no date is not a fresh date");
}

#[test]
fn checked_prices_survive_a_refresh_of_the_same_dump() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    let mut checked = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        None,
    )
    .expect("first refresh stores");
    checked.insert_checked("Axi A1 Relic", 17);
    // A non-relic too: the page refresh checks whatever is on screen, and `Serration` has a dump
    // price of 50 for the carried-over 42 to keep beating.
    checked.insert_checked("Serration", 42);

    // The same lagging dump comes back, as it does on any ordinary day.
    let refreshed = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        Some(&checked),
    )
    .expect("second refresh stores");

    assert_eq!(refreshed.price_for("Axi A1 Radiant"), Some(17));
    assert_eq!(
        refreshed.price_for("Serration"),
        Some(42),
        "a checked price outlives the refresh that re-parsed its dump"
    );
    let reloaded = cache.load_cached().expect("a stored table is readable");
    assert_eq!(
        reloaded.price_for("Axi A1 Relic"),
        Some(17),
        "the adopted price reaches disk, or the next launch re-sweeps"
    );
    assert_eq!(reloaded.price_for("Serration"), Some(42));
}

#[test]
fn a_newer_dump_discards_the_prices_checked_against_the_old_one() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    let mut checked = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        None,
    )
    .expect("first refresh stores");
    checked.insert_checked("Axi A1 Relic", 17);
    checked.insert_checked("Serration", 42);

    let refreshed = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-29", DUMP)]),
        TODAY,
        Some(&checked),
    )
    .expect("second refresh stores");

    assert_eq!(refreshed.dump_date(), "2026-07-29");
    assert_eq!(
        refreshed.price_for("Axi A1 Radiant"),
        None,
        "a price checked for another day's table is re-swept, not carried over"
    );
    assert_eq!(
        refreshed.price_for("Serration"),
        Some(50),
        "an item the new dump prices falls back to the new dump, not to the stale checked number"
    );
}

#[test]
fn the_reported_count_grows_as_relics_are_swept() {
    let mut table = table();
    let before = table.len();
    table.insert_checked("Axi A1 Relic", 17);

    assert_eq!(table.len(), before + 1);

    // Improving a price the dump already had is not another item priced.
    table.insert_checked("Serration", 42);
    assert_eq!(table.len(), before + 1);
}

#[test]
fn a_checked_price_outranks_the_dumps_for_the_same_item() {
    let mut table = table();
    assert_eq!(table.price_for("Serration"), Some(50), "the dump's median");

    table.insert_checked("Serration", 42);

    assert_eq!(table.price_for("Serration"), Some(42));
}

#[test]
fn a_checked_price_reaches_an_item_through_the_name_rules() {
    let dump = r#"{
        "Forma": [{"order_type":"sell","median":8.0,"volume":3}],
        "Axi A1 Relic": [{"order_type":"sell","median":25.0,"volume":30}]
    }"#;
    let mut table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-27").expect("parses");
    assert_eq!(
        table.price_for("Forma Blueprint"),
        Some(8),
        "the dump's median"
    );

    table.insert_checked("Forma", 6);
    table.insert_checked("Axi A1 Relic", 17);

    assert_eq!(table.price_for("Forma Blueprint"), Some(6));
    assert_eq!(table.price_for("Axi A1 Radiant"), Some(17));
}

#[test]
fn the_startup_refresh_must_adopt_from_the_current_table_not_a_pre_download_snapshot() {
    let snapshot = table(); // read from disk before the download began
    let mut current = table();
    current.insert_checked("Serration", 42); // a page refresh landed during the download

    let mut from_snapshot = table();
    from_snapshot.adopt(&snapshot);
    assert_eq!(
        from_snapshot.price_for("Serration"),
        Some(50),
        "adopting from the pre-download snapshot loses the checked price"
    );

    let mut from_current = table();
    from_current.adopt(&current);
    assert_eq!(from_current.price_for("Serration"), Some(42));
}

use warframe_acquisition::CollectionPriceCache;

#[test]
fn a_refreshed_table_is_readable_without_the_network() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    let source = FakeDumps::new(&[("2026-07-27", DUMP)]);

    refresh(&cache, &source, TODAY, None).expect("refresh stores");
    let cached = cache.load_cached().expect("a stored table is readable");

    assert_eq!(cached.price_for("Serration"), Some(50));
    assert_eq!(cached.dump_date(), "2026-07-27");
}

#[test]
fn an_empty_cache_directory_yields_no_table() {
    let directory = tempfile::tempdir().expect("temp dir");

    assert!(
        CollectionPriceCache::new(directory.path())
            .load_cached()
            .is_none()
    );
}

#[test]
fn a_failed_refresh_leaves_the_cached_prices_in_place() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        None,
    )
    .expect("first refresh stores");

    assert!(refresh(&cache, &FakeDumps::new(&[]), TODAY, None).is_err());

    let cached = cache.load_cached().expect("the old table survives");
    assert_eq!(cached.dump_date(), "2026-07-27");
    assert_eq!(cached.price_for("Serration"), Some(50));
}

#[test]
fn a_corrupt_cache_file_yields_no_table_rather_than_a_panic() {
    let directory = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        directory.path().join("collection-prices.json"),
        b"{not json",
    )
    .expect("write corrupt cache");

    assert!(
        CollectionPriceCache::new(directory.path())
            .load_cached()
            .is_none()
    );
}

#[test]
fn a_cache_written_by_an_older_parse_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let stored = r#"{"prices":{"Serration":48},"relic_names":["Axi A1 Relic"],"checked_prices":{"Axi A1 Relic":17},"dump_date":"2026-07-27"}"#;
    std::fs::write(directory.path().join("collection-prices.json"), stored).expect("write cache");

    assert!(
        CollectionPriceCache::new(directory.path())
            .load_cached()
            .is_none()
    );
}

#[test]
fn checked_prices_survive_the_disk_cache() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    let mut table = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        None,
    )
    .expect("refresh stores");
    table.insert_checked("Axi A1 Relic", 17);
    cache.store_table(&table).expect("store");

    let reloaded = cache.load_cached().expect("a stored table is readable");
    assert_eq!(reloaded.price_for("Axi A1 Radiant"), Some(17));
}

#[test]
fn a_cache_write_failure_is_not_blamed_on_the_dump() {
    let directory = tempfile::tempdir().expect("temp dir");
    // Create a file where the cache directory needs to be, so create_dir_all fails
    let blocking_file = directory.path().join("collection-prices");
    std::fs::write(&blocking_file, b"").expect("write blocking file");

    let cache = CollectionPriceCache::new(&blocking_file);
    let source = FakeDumps::new(&[("2026-07-27", DUMP)]);

    let result = refresh(&cache, &source, TODAY, None);
    assert!(matches!(result, Err(PriceDumpError::CacheWrite)));
}

#[test]
fn a_relic_nobody_is_selling_counts_as_answered() {
    let mut table = table();
    table.mark_checked_unpriced("Axi A1 Relic");

    assert!(table.has_been_checked("Axi A1 Relic"));
    assert!(!table.has_checked_price("Axi A1 Relic"));
    assert_eq!(table.price_for("Axi A1 Radiant"), None);
}

#[test]
fn a_price_replaces_the_mark_that_said_there_was_none() {
    let mut table = table();
    table.mark_checked_unpriced("Axi A1 Relic");
    table.insert_checked("Axi A1 Relic", 17);

    assert_eq!(table.price_for("Axi A1 Radiant"), Some(17));

    // And the reverse cannot undo it: a later empty-book reading does not erase a real price.
    table.mark_checked_unpriced("Axi A1 Relic");
    assert_eq!(table.price_for("Axi A1 Radiant"), Some(17));
    assert!(table.has_checked_price("Axi A1 Relic"));
}

#[test]
fn a_no_seller_answer_survives_the_same_dump_and_dies_to_a_newer_one() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cache = CollectionPriceCache::new(directory.path());
    let mut checked = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        None,
    )
    .expect("first refresh stores");
    checked.mark_checked_unpriced("Axi A1 Relic");

    let same_day = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-27", DUMP)]),
        TODAY,
        Some(&checked),
    )
    .expect("second refresh stores");
    assert!(
        same_day.has_been_checked("Axi A1 Relic"),
        "the same dump came back, so the sweep must not re-ask about a relic it already asked about"
    );
    assert!(
        cache
            .load_cached()
            .expect("a stored table is readable")
            .has_been_checked("Axi A1 Relic"),
        "the answer reaches disk, or a restart re-spends the request"
    );

    let newer = refresh(
        &cache,
        &FakeDumps::new(&[("2026-07-29", DUMP)]),
        TODAY,
        Some(&checked),
    )
    .expect("third refresh stores");
    assert!(
        !newer.has_been_checked("Axi A1 Relic"),
        "a new day's dump is a new day's question"
    );
}

#[test]
fn a_no_seller_answer_is_not_counted_as_a_priced_item() {
    let mut table = table();
    let before = table.len();
    table.mark_checked_unpriced("Axi A1 Relic");

    assert_eq!(table.len(), before);
}

#[test]
fn a_relic_price_carries_into_the_next_dump() {
    let priced = r#"{"Lith T11 Relic": [
        {"order_type":"closed","median":4.5,"subtype":"intact","volume":561}
    ]}"#;
    let silent = r#"{"Lith T11 Relic": [
        {"order_type":"sell","median":30.0,"subtype":"intact","volume":847}
    ]}"#;
    let yesterday =
        PriceTable::from_dump_json(priced.as_bytes(), "2026-07-29").expect("fixture parses");
    let mut today =
        PriceTable::from_dump_json(silent.as_bytes(), "2026-07-30").expect("fixture parses");
    assert_eq!(today.price_for("Lith T11 Intact"), None, "nothing traded");

    today.adopt(&yesterday);

    assert_eq!(
        today.price_for("Lith T11 Intact"),
        Some(5),
        "yesterday's traded price, not today's 30p six-pack ask"
    );
    assert!(
        !today.has_checked_price("Lith T11 Relic"),
        "a carried dump price is still a dump price"
    );

    // And it goes on carrying, so a relic that trades once a fortnight stays priced.
    let mut tomorrow =
        PriceTable::from_dump_json(silent.as_bytes(), "2026-07-31").expect("fixture parses");
    tomorrow.adopt(&today);
    assert_eq!(tomorrow.price_for("Lith T11 Intact"), Some(5));
}

#[test]
fn a_carried_relic_price_expires() {
    let priced = r#"{"Lith T11 Relic": [
        {"order_type":"closed","median":4.5,"subtype":"intact","volume":561}
    ]}"#;
    let old = PriceTable::from_dump_json(priced.as_bytes(), "2026-06-29").expect("fixture parses");

    let mut just_inside =
        PriceTable::from_dump_json(b"{}", "2026-07-29").expect("an empty dump parses");
    just_inside.adopt(&old);
    assert_eq!(just_inside.price_for("Lith T11 Intact"), Some(5), "30 days");

    let mut just_outside =
        PriceTable::from_dump_json(b"{}", "2026-07-30").expect("an empty dump parses");
    just_outside.adopt(&old);
    assert_eq!(just_outside.price_for("Lith T11 Intact"), None, "31 days");
}

#[test]
fn todays_dump_wins_and_only_relics_are_carried() {
    let yesterday = r#"{
        "Lith T11 Relic": [{"order_type":"closed","median":4.5,"subtype":"intact","volume":561}],
        "Serration": [{"order_type":"sell","median":50.0,"mod_rank":0,"volume":12}]
    }"#;
    let today = r#"{
        "Lith T11 Relic": [{"order_type":"closed","median":9.0,"subtype":"intact","volume":300}]
    }"#;
    let yesterday =
        PriceTable::from_dump_json(yesterday.as_bytes(), "2026-07-29").expect("fixture parses");
    let mut today =
        PriceTable::from_dump_json(today.as_bytes(), "2026-07-30").expect("fixture parses");

    today.adopt(&yesterday);

    assert_eq!(
        today.price_for("Lith T11 Intact"),
        Some(9),
        "today's trade, not yesterday's"
    );
    assert_eq!(
        today.price_for("Serration"),
        None,
        "a mod delisted from the dump reads as unpriced rather than as a month-old ask"
    );
}

#[test]
fn the_market_appetite_is_counted_from_completed_trades_alone() {
    let dump = r#"{
        "Quickdraw": [
            {"order_type":"closed","median":2.0,"mod_rank":0,"volume":0.1},
            {"order_type":"sell","median":2.0,"mod_rank":0,"volume":740}
        ],
        "Scan Matter": [{"order_type":"sell","median":240.0,"mod_rank":3,"volume":17}]
    }"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table.monthly_trades("Quickdraw"),
        Some(3),
        "a tenth of a trade a day is three a month, and the 740 people asking are not buyers"
    );
    assert_eq!(
        table.monthly_trades("Scan Matter"),
        None,
        "nobody completed a trade, so there is no appetite to report -- only an asking price"
    );
    assert_eq!(
        table.monthly_trades("Vitality"),
        None,
        "and an item the dump does not carry at all is not resolvable, let alone traded"
    );
}

#[test]
fn one_trade_is_too_thin_to_be_a_price_and_still_counts_as_a_trade() {
    let dump = r#"{"Pressure Point": [
        {"order_type":"closed","median":50.0,"mod_rank":0,"volume":1},
        {"order_type":"sell","median":1.0,"mod_rank":0,"volume":900}
    ]}"#;
    let table = PriceTable::from_dump_json(dump.as_bytes(), "2026-07-30").expect("fixture parses");

    assert_eq!(
        table.price_for("Pressure Point"),
        Some(1),
        "one trade at 50p against a 1p ask is one player's odd deal, and the ask bounds it"
    );
    assert_eq!(
        table.monthly_trades("Pressure Point"),
        Some(30),
        "that odd deal was still a trade, and thirty a month is the market this stack sells into"
    );
}

#[test]
fn a_quiet_day_averages_into_the_appetite_rather_than_replacing_it() {
    let yesterday = r#"{
        "Lith T11 Relic": [{"order_type":"closed","median":5.0,"subtype":"intact","volume":8}],
        "Intruder": [
            {"order_type":"closed","median":3.0,"mod_rank":0,"volume":6},
            {"order_type":"sell","median":3.0,"mod_rank":0,"volume":14436}
        ]
    }"#;
    let today = r#"{
        "Serration": [{"order_type":"sell","median":3.0,"mod_rank":0,"volume":90}],
        "Intruder": [{"order_type":"sell","median":3.0,"mod_rank":0,"volume":14436}]
    }"#;
    let yesterday =
        PriceTable::from_dump_json(yesterday.as_bytes(), "2026-07-29").expect("fixture parses");
    let mut today =
        PriceTable::from_dump_json(today.as_bytes(), "2026-07-30").expect("fixture parses");

    today.adopt(&yesterday);

    assert_eq!(today.price_for("Lith T11 Intact"), Some(5));
    assert_eq!(
        today.monthly_trades("Lith T11 Intact"),
        Some(120),
        "eight trades one day and none the next is four a day, not eight"
    );
    assert_eq!(
        today.monthly_trades("Intruder"),
        Some(90),
        "a quiet day is not an unsellable item, and not a free pass either"
    );
    assert_eq!(
        today.monthly_trades("Serration"),
        None,
        "an item no dump in hand has seen trade is still untraded"
    );
}

#[test]
fn reloading_a_daily_dump_keeps_its_trade_rates() {
    let yesterday = br#"{
        "Quickdraw": [{"order_type":"closed","median":5.0,"volume":6}],
        "Intruder": [{"order_type":"closed","median":5.0,"volume":8}]
    }"#;
    let today = br#"{
        "Quickdraw": [{"order_type":"closed","median":5.0,"volume":2},
                      {"order_type":"sell","median":5.0}],
        "Intruder": [{"order_type":"sell","median":5.0}]
    }"#;
    let yesterday = PriceTable::from_dump_json(yesterday, "2026-07-29").unwrap();
    let mut averaged = PriceTable::from_dump_json(today, "2026-07-30").unwrap();
    averaged.adopt(&yesterday);
    assert_eq!(averaged.monthly_trades("Quickdraw"), Some(120));
    assert_eq!(averaged.monthly_trades("Intruder"), Some(120));

    let mut reloaded = PriceTable::from_dump_json(today, "2026-07-30").unwrap();
    reloaded.adopt(&averaged);
    assert_eq!(reloaded.monthly_trades("Quickdraw"), Some(120));
    assert_eq!(reloaded.monthly_trades("Intruder"), Some(120));

    let mut next = PriceTable::from_dump_json(today, "2026-07-31").unwrap();
    next.adopt(&reloaded);
    assert_eq!(next.monthly_trades("Quickdraw"), Some(100));
    assert_eq!(next.monthly_trades("Intruder"), Some(80));
}

#[test]
fn a_carried_trade_count_expires() {
    let old = r#"{"Intruder": [
        {"order_type":"closed","median":3.0,"mod_rank":0,"volume":6},
        {"order_type":"sell","median":3.0,"mod_rank":0,"volume":14436}
    ]}"#;
    let today = r#"{"Intruder": [{"order_type":"sell","median":3.0,"mod_rank":0,"volume":14436}]}"#;
    let old = PriceTable::from_dump_json(old.as_bytes(), "2026-06-29").expect("fixture parses");

    let mut within =
        PriceTable::from_dump_json(today.as_bytes(), "2026-07-29").expect("fixture parses");
    within.adopt(&old);
    assert_eq!(within.monthly_trades("Intruder"), Some(90), "thirty days");

    let mut past =
        PriceTable::from_dump_json(today.as_bytes(), "2026-07-30").expect("fixture parses");
    past.adopt(&old);
    assert_eq!(past.monthly_trades("Intruder"), None, "thirty-one does not");
}

#[test]
fn exact_rank_quotes_never_reuse_another_rank_and_old_caches_stay_readable() {
    let dump = br#"{"Primed Continuity":[
        {"order_type":"sell","median":12,"mod_rank":0},
        {"order_type":"sell","median":70,"mod_rank":5},
        {"order_type":"sell","median":130,"mod_rank":10}]}"#;
    let table = PriceTable::from_dump_json(dump, "2026-07-30").unwrap();
    assert_eq!(table.exact_rank_price("Primed Continuity", 0), Some(12));
    assert_eq!(table.exact_rank_price("Primed Continuity", 5), Some(70));
    assert_eq!(table.exact_rank_price("Primed Continuity", 10), Some(130));
    assert_eq!(table.exact_rank_price("Primed Continuity", 8), None);
    let mut old = serde_json::to_value(&table).unwrap();
    old.as_object_mut().unwrap().remove("exact_rank_prices");
    old.as_object_mut().unwrap().remove("exact_quotes");
    let old: PriceTable = serde_json::from_value(old).unwrap();
    assert_eq!(old.exact_rank_price("Primed Continuity", 0), None);
    assert_eq!(old.exact_rank_price("Primed Continuity", 10), None);
    assert_eq!(
        old.ranked_price_for("Primed Continuity", Some(10), Some(true))
            .platinum,
        Some(130)
    );
}

#[test]
fn strict_listing_quotes_never_borrow_aliases_subtypes_or_unranked_live_checks() {
    let dump = br#"{"Axi A1 Relic":[
      {"order_type":"closed","volume":5,"median":3,"subtype":"intact"},
      {"order_type":"closed","volume":5,"median":8,"subtype":"radiant"}],
      "Primed Continuity":[{"order_type":"sell","median":12,"mod_rank":0},{"order_type":"sell","median":27,"mod_rank":5}],
      "Foo Blueprint":[{"order_type":"sell","median":4}]}"#;
    let mut table = PriceTable::from_dump_json(dump, "2026-07-30").unwrap();
    table.insert_checked("Primed Continuity", 99);
    assert_eq!(
        table.exact_listing_price("Primed Continuity", None, Some(0)),
        Some(12)
    );
    assert_eq!(
        table.exact_listing_price("Primed Continuity", None, Some(5)),
        Some(27)
    );
    assert_eq!(
        table.exact_listing_price("Primed Continuity", None, Some(10)),
        None
    );
    assert_eq!(
        table.exact_listing_price("Axi A1 Relic", Some("radiant"), None),
        Some(8)
    );
    assert_eq!(
        table.exact_listing_price("Axi A1 Relic", Some("flawless"), None),
        None
    );
    assert_eq!(table.exact_listing_price("Foo", None, None), None);
    assert_eq!(
        table.exact_listing_price("Foo Blueprint", None, None),
        Some(4)
    );
    assert_eq!(table.price_for("Primed Continuity"), Some(99));
}

#[test]
fn legacy_cache_is_readable_and_same_date_refresh_upgrades_exact_quotes() {
    let directory = tempfile::tempdir().unwrap();
    let cache = CollectionPriceCache::new(directory.path());
    let table = PriceTable::from_dump_json(
        br#"{"Primed Continuity":[{"order_type":"sell","median":12,"mod_rank":0}]}"#,
        "2026-07-30",
    )
    .unwrap();
    let mut legacy = serde_json::to_value(&table).unwrap();
    legacy["schema"] = serde_json::json!(3);
    legacy.as_object_mut().unwrap().remove("exact_quotes");
    std::fs::write(
        directory.path().join("collection-prices.json"),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let old = cache.load_cached().unwrap();
    assert!(old.needs_exact_refresh());
    assert_eq!(old.price_for("Primed Continuity"), Some(12));
    assert_eq!(old.exact_rank_price("Primed Continuity", 0), None);
    let mut refreshed = table;
    refreshed.adopt(&old);
    assert!(!refreshed.needs_exact_refresh());
    assert_eq!(refreshed.exact_rank_price("Primed Continuity", 0), Some(12));
}
