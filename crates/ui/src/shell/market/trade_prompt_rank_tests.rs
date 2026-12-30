use super::*;
use crate::shell::{Shell, ShellOptions};
use runtime::Runtime;
use runtime::fake::FakeBackend;
use runtime::market::OrderSide;
use slint::{ComponentHandle, Model};
use std::sync::Arc;

#[test]
fn simultaneous_trades_remain_independently_targeted() {
    crate::test_support::set_headless_platform(false);
    let fake = Arc::new(FakeBackend::new());
    let shell = Shell::new(
        Runtime::start(fake.backends()).unwrap(),
        ShellOptions::default(),
    )
    .unwrap();
    let state = &shell.state;
    let ui = &shell.ui;
    ui.show().unwrap();
    ui.window().set_size(slint::LogicalSize::new(900.0, 560.0));
    {
        let mut slices = state.slices.borrow_mut();
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
        Arc::make_mut(&mut slices.data).profile.generation = 4;
        let market = Arc::make_mut(&mut slices.market);
        market.link = LinkState::Linked;
        market.account_generation = 5;
        market.fetched_at = Some(1);
        market.orders = vec![
            OrderRow {
                order_id: "blueprint".into(),
                item_id: "cinta".into(),
                name: Some("Cinta Upper Limb Blueprint".into()),
                subtype: Some("blueprint".into()),
                side: OrderSide::Sell,
                quantity: 1,
                per_trade: 1,
                platinum: 14,
                ..Default::default()
            },
            OrderRow {
                order_id: "arcane".into(),
                item_id: "deadhead".into(),
                name: Some("Secondary Deadhead".into()),
                rank: Some(5),
                side: OrderSide::Sell,
                quantity: 1,
                per_trade: 1,
                platinum: 8,
                ..Default::default()
            },
            OrderRow {
                order_id: "other".into(),
                item_id: "other".into(),
                name: Some("Other Part".into()),
                side: OrderSide::Sell,
                quantity: 1,
                per_trade: 1,
                platinum: 12,
                ..Default::default()
            },
            OrderRow {
                order_id: "adaptation".into(),
                item_id: "adaptation".into(),
                name: Some("Adaptation".into()),
                rank: Some(0),
                side: OrderSide::Sell,
                quantity: 1,
                per_trade: 1,
                platinum: 5,
                ..Default::default()
            },
        ]
        .into();
    }
    let cue = |sequence, name: String, platinum, id: &str| TradeSale {
        sequence,
        at: u64::MAX,
        profile_generation: 4,
        account_generation: 5,
        known_order_ids: Some(vec![id.to_owned()].into()),
        offered: vec![(name, 1)],
        platinum,
    };
    let mut adaptation = cue(1, "Adaptation (RARE RANK 0)".into(), 5, "adaptation");
    adaptation.offered.push(("Kymaeros (M)".into(), 1));
    state.receive_trade_sales(&[
        adaptation,
        cue(2, "Cinta Upper Limb Blueprint".into(), 14, "blueprint"),
        cue(
            3,
            format!("Secondary Deadhead {}", "\u{e09f}".repeat(5)),
            8,
            "arcane",
        ),
        cue(4, "Cinta Upper Limb Blueprint".into(), 14, "blueprint"),
        cue(5, "Other Part".into(), 12, "other"),
    ]);
    state.advance_trade_prompt(ui);
    let rows = ui.get_trade_sale_prompts();
    assert_eq!(rows.row_count(), 3);
    assert_eq!(rows.row_data(0).unwrap().item, "Adaptation · Rank 0 × 1");
    assert_eq!(
        rows.row_data(1).unwrap().item,
        "Cinta Upper Limb Blueprint × 1"
    );
    assert_eq!(
        rows.row_data(2).unwrap().item,
        "Secondary Deadhead · Rank 5 × 1"
    );
    assert_eq!(state.trade_prompts.borrow().pending.len(), 2);
    let mut headers: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Trade detected")
            .map(|header| header.absolute_position().y as i32)
            .collect();
    headers.sort();
    headers.dedup();
    assert_eq!(headers.len(), 3);
    let buttons: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Dismiss").collect();
    assert!(!buttons.is_empty());
    assert!(
        buttons
            .iter()
            .all(|button| button.absolute_position().y + button.size().height <= 560.0)
    );
    let snapshot = ui.window().take_snapshot().unwrap();
    if std::env::var_os("VOIDVIEW_TRADE_PROMPT_SCREENSHOT").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/agent-logs/trade-prompts/stack.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            snapshot.width(),
            snapshot.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(snapshot.as_bytes())
            .unwrap();
    }

    ui.invoke_trade_sale_yes_for("2".into());
    // Neither the repeated ID nor the shifted card can be acted on by a double-click.
    ui.invoke_trade_sale_yes_for("2".into());
    ui.invoke_trade_sale_yes_for("3".into());
    assert_eq!(state.market.borrow().sales.entries.len(), 1);
    assert_eq!(
        state.market.borrow().sales.entries[0].original.order_id,
        "blueprint"
    );
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(401));
    let remaining = ui.get_trade_sale_prompts();
    assert_eq!(remaining.row_count(), 3);
    assert_eq!(remaining.row_data(0).unwrap().id, "1");
    assert_eq!(remaining.row_data(1).unwrap().id, "3");
    assert_eq!(remaining.row_data(2).unwrap().id, "5");
    assert!(state.trade_prompts.borrow().pending.is_empty());
    ui.invoke_trade_sale_dismiss_for("3".into());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(401));
    ui.invoke_trade_sale_yes_for("1".into());
    let market = state.market.borrow();
    assert_eq!(market.sales.entries.len(), 2);
    assert_eq!(market.sales.entries[1].original.order_id, "adaptation");
    assert!(market.sales.entries.iter().all(|sale| sale.quantity == 1));
}
