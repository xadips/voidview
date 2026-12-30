use super::*;
use crate::shell::{Shell, ShellOptions};
use runtime::Runtime;
use runtime::fake::FakeBackend;
use runtime::market::OrderSide;
use slint::ComponentHandle;
use std::sync::Arc;

#[test]
fn prompts_match_blueprint_and_ranked_arcane_after_dismissal() {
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
    for (event, expected) in [
        (adaptation, "Adaptation · Rank 0 × 1"),
        (
            cue(2, "Cinta Upper Limb Blueprint".into(), 14, "blueprint"),
            "Cinta Upper Limb Blueprint × 1",
        ),
        (
            cue(
                3,
                format!("Secondary Deadhead {}", "\u{e09f}".repeat(5)),
                8,
                "arcane",
            ),
            "Secondary Deadhead · Rank 5 × 1",
        ),
    ] {
        state.receive_trade_sales(&[event]);
        state.advance_trade_prompt(ui);
        assert_eq!(ui.get_trade_sale_item(), expected);
        ui.invoke_trade_sale_dismiss();
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(401));
    }
}
