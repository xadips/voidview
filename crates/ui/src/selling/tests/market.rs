use super::*;

#[test]
fn inventory_order_summary_distinguishes_sides_bulk_and_multiple_orders() {
    use runtime::market::{OrderRow, OrderSide};
    let mut order = OrderRow {
        order_id: "one".into(),
        name: Some("Canonical name".into()),
        side: OrderSide::Buy,
        platinum: 12,
        quantity: 6,
        per_trade: 3,
        visible: false,
        ..Default::default()
    };
    let project = |orders: Vec<&OrderRow>| {
        let entry = Entry {
            row: SellingRow {
                item: CollectionRow {
                    name: "Display name".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            key: None,
            orders,
            listed: Some(true),
            evidence: Default::default(),
            favorite: false,
            stock: Stock::default(),
            book: None,
        };
        inventory_card(&entry, &HashMap::new(), None, None)
    };
    let card = project(vec![&order]);
    assert_eq!(card.order_summary, "Hidden Buy 6 · 12p/3 ›");
    assert_eq!(card.order_id, "one");
    assert_eq!(card.order_name, "Canonical name");
    let sell = OrderRow {
        side: OrderSide::Sell,
        visible: true,
        ..order.clone()
    };
    let card = project(vec![&order, &sell]);
    assert_eq!(card.order_summary, "2 orders ›");
    assert_eq!(card.order_id, "");
    assert!(card.order_summary_hint.contains("Visibility varies"));
    order.per_trade = 1;
    order.side = OrderSide::Sell;
    order.visible = true;
    assert_eq!(project(vec![&order]).order_summary, "Sell 6 × 12p ›");
}

#[test]
fn inventory_refresh_shows_snapshot_or_loading() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    let mut slice = SellingSlice::default();
    update_fixture_state(&ui, &slice, None, true);
    assert!(ui.get_selling_status().contains("Updating inventory…"));
    assert_eq!(ui.get_selling_page_label(), "Loading inventory…");
    assert_eq!(ui.get_selling_totals(), "Loading inventory…");
    slice.inventory_saved_at = Some(1);
    update_fixture_state(&ui, &slice, None, true);
    assert_eq!(ui.get_selling_page_label(), "Loading items…");
    slice.listings = Listings::Available;
    slice.has_listings = true;
    slice.rows = Arc::from([SellingRow {
        item: CollectionRow {
            id: "fixture".into(),
            name: "Fixture item".into(),
            quantity: 2,
            ..Default::default()
        },
        ..Default::default()
    }]);
    update_fixture_state(&ui, &slice, None, true);
    assert!(ui.get_selling_status().contains("Snapshot from"));
    assert!(
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == "Fixture item")
    );
    update_fixture(&ui, &slice);
    assert!(ui.get_selling_status().contains("Saved inventory"));
    assert!(!ui.get_selling_status().contains("Updating"));
}
