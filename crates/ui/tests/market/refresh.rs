use super::*;

#[test]
fn existing_orders_remain_actionable_during_inventory_refresh() {
    harness::set_headless_platform(false);
    let fixture = Arc::new(Mutex::new(Fixture {
        orders: vec![
            json!({"id":"000000000000000000000001", "itemId":ITEM, "type":"sell", "platinum":9, "quantity":3, "perTrade":1, "visible":true}),
        ],
        ..Fixture::default()
    }));
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows_at(
                vec![CollectionRow {
                    id: PATH.into(),
                    name: "Braton Prime Blueprint".into(),
                    quantity: 8,
                    equipped: Some(0),
                    ..Default::default()
                }],
                "2026-08-01T10:00:00Z",
            )
            .with_keyring(Box::new(Keyring(Arc::new(FakeKeyring::default()))))
            .with_market_transport(Transport(Arc::clone(&fixture))),
    );
    // Always release the held game read, even if an assertion fails.
    struct Release(Arc<FakeBackend>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.hold_inventory(false);
        }
    }
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            market_orders: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    wait(&shell, || {
        !ui.get_market_busy() && !fake.monitor_sinks().is_empty()
    });
    ui.set_market_token("fixture-token".into());
    ui.invoke_market_action(ui::MarketAction::LinkToken);
    wait(&shell, || {
        !ui.get_market_busy() && ui.get_market_orders().row_count() == 1
    });
    runtime.dispatch(CollectionIntent::RefreshInventory);
    wait(&shell, || {
        let collection = shell.slices().collection.clone();
        collection.live_read && collection.inventory == runtime::collection::RefreshState::Idle
    });
    ui.invoke_market_select_order("000000000000000000000001".into());
    ui.set_market_order_price("10".into());
    fake.hold_inventory(true);
    let guard = Release(Arc::clone(&fake));
    assert!(
        fake.monitor_sinks()
            .pop()
            .unwrap()
            .send(runtime::Observation::InventorySynced)
    );
    wait(&shell, || {
        shell.slices().collection.inventory == runtime::collection::RefreshState::Running
    });
    assert_eq!(ui.get_market_order_mode(), 1);
    assert_eq!(ui.get_market_order_price(), "10");
    assert!(!ui.get_market_busy());
    let row = ui.get_market_orders().row_data(0).unwrap();
    assert!(row.can_edit && row.can_sold);
    assert!(!row.can_add);
    ui.set_market_order_quantity("4".into());
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert!(fixture.lock().unwrap().writes.is_empty());
    assert!(ui.get_market_result().contains("refresh inventory"));
    assert_eq!(ui.get_market_order_mode(), 1);
    ui.set_market_order_quantity("3".into());
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes.last().unwrap().1,
        json!({"platinum":10})
    );
    let row = || ui.get_market_orders().row_data(0).unwrap();
    ui.invoke_market_row_action(ui::MarketRowAction::Visibility, row());
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes.last().unwrap().1,
        json!({"visible":false})
    );
    ui.invoke_market_row_action(ui::MarketRowAction::Edit, row());
    ui.set_market_order_quantity("2".into());
    ui.invoke_market_action(ui::MarketAction::UpdateOrder);
    wait(&shell, || !ui.get_market_busy());
    assert_eq!(
        fixture.lock().unwrap().writes.last().unwrap().1,
        json!({"platinum":10,"quantity":2})
    );
    record_and_remove(&shell, &fake, &fixture);
    assert_eq!(
        shell.slices().collection.inventory,
        runtime::collection::RefreshState::Running
    );
    drop(guard);
    runtime.shutdown();
}

fn record_and_remove(shell: &Shell, fake: &FakeBackend, fixture: &Mutex<Fixture>) {
    let ui = shell.window();
    let trade = runtime::Observation::TradeCompleted(runtime::CompletedTrade {
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 2,
        uptime_ms: 1,
        partner: "fixture".into(),
        offered: vec![("Braton Prime Blueprint".into(), 1)],
        received: vec![("Platinum".into(), 10)],
    });
    assert!(fake.monitor_sinks().pop().unwrap().send(trade));
    wait(shell, || !first_trade(ui).item.is_empty());
    confirm_trade(ui);
    assert!(ui.get_market_sales_queued());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(11));
    shell.pump();
    wait(shell, || {
        !ui.get_market_busy() && !ui.get_market_sales_queued()
    });
    assert_eq!(
        fixture.lock().unwrap().writes.last().unwrap(),
        &("close".into(), json!({"quantity":1}))
    );
    ui.invoke_market_row_action(
        ui::MarketRowAction::Remove,
        ui.get_market_orders().row_data(0).unwrap(),
    );
    assert!(ui.get_market_confirm_remove());
    ui.invoke_market_action(ui::MarketAction::ConfirmRemove);
    wait(shell, || !ui.get_market_busy());
    assert_eq!(fixture.lock().unwrap().writes.last().unwrap().0, "delete");
}
