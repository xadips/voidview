use slint::Model;
use std::collections::VecDeque;
use std::rc::Rc;

use runtime::access::AccessMode;
use runtime::market::{
    LinkState, MarketIntent, OrderRow, TradeSale, match_sale, sale_includes_order,
};
use runtime::{IntentId, Outcome, Slices};

use super::{EditorMode, State};
use crate::{MainWindow, TradePromptRow};

#[derive(Default)]
pub(in crate::shell) struct Prompts {
    pub last_sequence: u64,
    pending: VecDeque<TradeSale>,
    shown: Vec<Bound>,
    request: Option<IntentId>,
    status_attempted: bool,
    orders_attempted: bool,
    cooldown: bool,
    timer: slint::Timer,
    manual_sales: VecDeque<ManualSale>,
}

struct ManualSale {
    order: OrderRow,
    profile: u64,
    account: u64,
    at: u64,
}

struct Bound {
    event: TradeSale,
    order: OrderRow,
    quantity: u32,
    units: u32,
    profile: u64,
    account: u64,
}

impl Prompts {
    pub(in crate::shell) fn starting_after(runtime: &runtime::Runtime) -> Self {
        let last_sequence = runtime
            .snapshot()
            .slices
            .trade_sales
            .events
            .iter()
            .map(|event| event.sequence)
            .max()
            .unwrap_or(0);
        Self {
            last_sequence,
            ..Self::default()
        }
    }
}

impl State {
    pub(super) fn record_manual_sale(&self, order: &OrderRow, scope: (u64, u64)) {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut prompts = self.trade_prompts.borrow_mut();
        prompts.manual_sales.retain(|sale| {
            (sale.profile, sale.account) == scope
                && (sale.order.order_id != order.order_id
                    || sale.order.sale_terms() != order.sale_terms())
        });
        if prompts.manual_sales.len() == 64 {
            prompts.manual_sales.pop_front();
        }
        prompts.manual_sales.push_back(ManualSale {
            order: order.clone(),
            profile: scope.0,
            account: scope.1,
            at,
        });
    }

    pub(in crate::shell) fn receive_trade_sales(&self, events: &[TradeSale]) {
        let mut prompts = self.trade_prompts.borrow_mut();
        if events.is_empty() {
            prompts.pending.clear();
            prompts.shown.clear();
            prompts.request = None;
            prompts.status_attempted = false;
            prompts.orders_attempted = false;
            prompts.manual_sales.clear();
        }
        for event in events {
            if event.sequence > prompts.last_sequence {
                prompts.last_sequence = event.sequence;
                if prompts.pending.len() < 64 {
                    prompts.pending.push_back(event.clone());
                }
            }
        }
    }

    pub(in crate::shell) fn trade_prompt_outcomes(
        &self,
        outcomes: &[(IntentId, Outcome)],
        missed: bool,
    ) {
        let mut prompts = self.trade_prompts.borrow_mut();
        if let Some(id) = prompts.request
            && (missed || outcomes.iter().any(|(i, o)| *i == id && o.is_final()))
        {
            let failed = missed
                || outcomes
                    .iter()
                    .any(|(i, o)| *i == id && matches!(o, Outcome::Failed(_)));
            prompts.request = None;
            if failed {
                prompts.pending.pop_front();
                prompts.status_attempted = false;
                prompts.orders_attempted = false;
            }
        }
    }

    pub(in crate::shell) fn render_trade_prompt(&self, ui: &MainWindow, slices: &Slices) {
        let prompts = self.trade_prompts.borrow();
        let rows: Vec<_> = prompts.shown.iter().map(|shown| {
            let name = shown.order.name.as_deref().unwrap_or(&shown.order.item_id);
            let rank = shown.order.rank.map(|n| format!(" · Rank {n}")).unwrap_or_default();
            let subtype = shown.order.subtype.as_deref().filter(|s| {
                !(s.eq_ignore_ascii_case("blueprint") && name.to_ascii_lowercase().ends_with(" blueprint"))
            }).map(|s| format!(" · {s}")).unwrap_or_default();
            let remaining = shown.quantity - shown.units;
            let question = if remaining == 0 && shown.units == 1 {
                "Mark the last one sold and close this listing?".to_owned()
            } else if remaining == 0 {
                format!("Mark the last {} sold and close this listing?", shown.units)
            } else {
                format!("Mark {} sold? Expect {remaining} left. A concurrent sale could close the listing.", shown.units)
            };
            TradePromptRow {
                id: shown.event.sequence.to_string().into(),
                item: format!("{name}{rank}{subtype} × {}", shown.units).into(),
                question: question.into(),
                blocked: self.trade_prompt_blocked(shown, slices).into(),
            }
        }).collect();
        let current = ui.get_trade_sale_prompts();
        if current.row_count() != rows.len()
            || current.iter().zip(&rows).any(|(a, b)| {
                a.id != b.id
                    || a.item != b.item
                    || a.question != b.question
                    || a.blocked != b.blocked
            })
        {
            ui.set_trade_sale_prompts(slint::ModelRc::new(slint::VecModel::from(rows)));
        }
    }

    fn trade_prompt_blocked(&self, shown: &Bound, slices: &Slices) -> &'static str {
        let market = self.market.borrow();
        if market.pending.is_some() || market.sales.sending {
            "Waiting for the market action to finish."
        } else if market.selected_order == shown.order.order_id && market.editor == EditorMode::Edit
        {
            "Finish editing this listing first."
        } else if !market.sales.entries.is_empty() && !market.sales.valid(slices) {
            "Waiting for queued sales to be resolved."
        } else {
            ""
        }
    }

    fn shown_trade_valid(&self, shown: &Bound, slices: &Slices) -> bool {
        let queued = self
            .market
            .borrow()
            .sales
            .entries
            .iter()
            .find(|s| s.original.order_id == shown.order.order_id)
            .map_or(0, |s| s.quantity);
        slices.setup.mode == AccessMode::Full
            && slices.setup.preferences.trade_sale_prompts
            && slices.data.profile.generation == shown.profile
            && slices.market.account_generation == shown.account
            && slices.market.link == LinkState::Linked
            && slices.market.orders.iter().any(|o| {
                o.order_id == shown.order.order_id && o.sale_terms() == shown.order.sale_terms()
            })
            && shown.order.quantity.checked_sub(queued) == Some(shown.quantity)
    }

    pub(in crate::shell) fn advance_trade_prompt(&self, ui: &MainWindow) {
        self.fill_trade_prompts();
        self.render_trade_prompt(ui, &self.slices.borrow());
    }

    fn fill_trade_prompts(&self) {
        let mut deferred = 0;
        loop {
            let slices = self.slices.borrow();
            let mut prompts = self.trade_prompts.borrow_mut();
            prompts.manual_sales.retain(|sale| {
                sale.profile == slices.data.profile.generation
                    && sale.account == slices.market.account_generation
            });
            if slices.setup.mode != AccessMode::Full || !slices.setup.preferences.trade_sale_prompts
            {
                prompts.pending.clear();
                prompts.shown.clear();
                prompts.request = None;
                prompts.status_attempted = false;
                prompts.orders_attempted = false;
            }
            let manual = std::mem::take(&mut prompts.manual_sales);
            prompts.shown.retain(|shown| {
                self.shown_trade_valid(shown, &slices) && !manual_conflicts(&shown.event, &manual)
            });
            prompts.manual_sales = manual;
            if prompts.shown.len() >= 3 || deferred >= prompts.pending.len() {
                return;
            }
            if prompts.cooldown || prompts.request.is_some() {
                return;
            }
            let Some(event) = prompts.pending.front().cloned() else {
                return;
            };
            if event.profile_generation != slices.data.profile.generation
                || event.account_generation != slices.market.account_generation
            {
                discard_front(&mut prompts);
                continue;
            }
            // Wait for an existing order read or action before starting another read.
            let status_unknown = slices.market.link == LinkState::Unlinked;
            let needs_read = (status_unknown && !prompts.status_attempted)
                || (slices.market.link == LinkState::Linked
                    && slices.market.fetched_at.is_none()
                    && !prompts.orders_attempted);
            if needs_read
                && (self.market.borrow().pending.is_some()
                    || self.inventory_order_request_pending())
            {
                return;
            }
            let request = match slices.market.link {
                LinkState::Unlinked if status_unknown && !prompts.status_attempted => {
                    prompts.status_attempted = true;
                    Some(MarketIntent::RefreshStatus)
                }
                LinkState::Linked
                    if slices.market.fetched_at.is_none() && !prompts.orders_attempted =>
                {
                    prompts.orders_attempted = true;
                    Some(MarketIntent::RefreshOrders)
                }
                _ => None,
            };
            if let Some(request) = request {
                drop(prompts);
                drop(slices);
                let id = self.market_dispatch(request, false);
                let mut prompts = self.trade_prompts.borrow_mut();
                prompts.request = id;
                if id.is_none() {
                    prompts.status_attempted = false;
                    prompts.orders_attempted = false;
                }
                return;
            }
            let matched = self.match_trade(&event, &slices, &prompts.manual_sales);
            if let Some(bound) = matched {
                if prompts
                    .shown
                    .iter()
                    .any(|shown| shown.order.order_id == bound.order.order_id)
                {
                    prompts.pending.rotate_left(1);
                    deferred += 1;
                    continue;
                }
                prompts.shown.push(bound);
            }
            discard_front(&mut prompts);
            deferred = 0;
        }
    }

    fn match_trade(
        &self,
        event: &TradeSale,
        slices: &Slices,
        manual: &VecDeque<ManualSale>,
    ) -> Option<Bound> {
        if slices.market.link != LinkState::Linked || slices.market.fetched_at.is_none() {
            return None;
        }
        if manual_conflicts(event, manual) {
            return None;
        }
        let mut originals: Vec<_> = slices.market.orders.iter().cloned().collect();
        for sale in manual.iter().filter(|sale| event.at <= sale.at) {
            if !originals.iter().any(|o| o.order_id == sale.order.order_id) {
                originals.push(sale.order.clone());
            }
        }
        for row in &mut originals {
            if crate::market_orders::valid_lot(row).is_none() {
                row.per_trade = 0;
            }
        }
        let (original, units) = match_sale(&event.offered, event.platinum, &originals)?;
        if !listing_existed_at_trade(original, event)
            || manual
                .iter()
                .any(|sale| sale.order.order_id == original.order_id && event.at <= sale.at)
        {
            return None;
        }
        let order = slices
            .market
            .orders
            .iter()
            .find(|row| row.order_id == original.order_id)?
            .clone();
        let mut projected = slices.clone();
        self.market.borrow().sales.apply(&mut projected);
        let row = projected
            .market
            .orders
            .iter()
            .find(|row| row.order_id == order.order_id)?;
        if row.quantity < units {
            return None;
        }
        Some(Bound {
            event: event.clone(),
            order,
            quantity: row.quantity,
            units,
            profile: event.profile_generation,
            account: event.account_generation,
        })
    }
}

fn manual_conflicts(event: &TradeSale, manual: &VecDeque<ManualSale>) -> bool {
    manual
        .iter()
        .any(|sale| event.at <= sale.at && sale_includes_order(&event.offered, &sale.order))
}

fn listing_existed_at_trade(order: &OrderRow, event: &TradeSale) -> bool {
    let updated = order
        .updated_at
        .and_then(|at| u64::try_from(at).ok())
        .filter(|at| *at > 0);
    match &event.known_order_ids {
        Some(ids) => {
            ids.iter().any(|id| id == &order.order_id) && updated.is_none_or(|at| at < event.at)
        }
        None => updated.is_some_and(|at| at < event.at),
    }
}

fn discard_front(prompts: &mut Prompts) {
    prompts.pending.pop_front();
    prompts.status_attempted = false;
    prompts.orders_attempted = false;
}

fn pause_between_prompts(state: &Rc<State>) {
    let mut prompts = state.trade_prompts.borrow_mut();
    if prompts.cooldown {
        return;
    }
    prompts.cooldown = true;
    let weak = Rc::downgrade(state);
    prompts.timer.start(
        slint::TimerMode::SingleShot,
        std::time::Duration::from_millis(400),
        move || {
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
            {
                state.trade_prompts.borrow_mut().cooldown = false;
                state.advance_trade_prompt(&ui);
            }
        },
    );
}

fn respond(state: &Rc<State>, id: &str, yes: bool) {
    let Some(ui) = state.ui.upgrade() else {
        return;
    };
    let index = {
        let prompts = state.trade_prompts.borrow();
        if prompts.cooldown {
            return;
        }
        let Some(index) = prompts
            .shown
            .iter()
            .position(|shown| shown.event.sequence.to_string() == id)
        else {
            return;
        };
        let shown = &prompts.shown[index];
        let slices = state.slices.borrow();
        if yes
            && (!state.shown_trade_valid(shown, &slices)
                || manual_conflicts(&shown.event, &prompts.manual_sales)
                || !state.trade_prompt_blocked(shown, &slices).is_empty())
        {
            return;
        }
        index
    };
    let shown = state.trade_prompts.borrow_mut().shown.remove(index);
    pause_between_prompts(state);
    if yes {
        state.queue_bound_sale(&ui, &shown.order, shown.quantity, shown.units, false);
    }
    state.advance_trade_prompt(&ui);
}

pub(in crate::shell) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_trade_sale_yes_for(move |id| {
        if let Some(state) = weak.upgrade() {
            respond(&state, &id, true);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_trade_sale_dismiss_for(move |id| {
        if let Some(state) = weak.upgrade() {
            respond(&state, &id, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::{Shell, ShellOptions};
    use runtime::Runtime;
    use runtime::fake::FakeBackend;
    use runtime::market::OrderSide;
    use slint::ComponentHandle;
    use std::sync::Arc;

    fn first(ui: &MainWindow) -> TradePromptRow {
        ui.get_trade_sale_prompts().row_data(0).unwrap_or_default()
    }
    fn yes(ui: &MainWindow) {
        ui.invoke_trade_sale_yes_for(first(ui).id);
    }
    fn dismiss(ui: &MainWindow) {
        ui.invoke_trade_sale_dismiss_for(first(ui).id);
    }

    fn screenshot_if_requested(ui: &MainWindow) {
        if std::env::var_os("VOIDVIEW_TRADE_PROMPT_SCREENSHOT").is_none() {
            return;
        }
        let snapshot = ui.window().take_snapshot().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/agent-logs/trade-prompts/compact.png");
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

    fn assert_waiting_actions_keep_prompt(state: &State, ui: &MainWindow) {
        {
            let mut market = state.market.borrow_mut();
            market.selected_order = "fixture".into();
            market.editor = EditorMode::Edit;
        }
        state.advance_trade_prompt(ui);
        assert!(first(ui).blocked.contains("editing"));
        yes(ui);
        assert!(state.market.borrow().sales.entries.is_empty());
        assert!(!first(ui).item.is_empty());
        {
            let mut market = state.market.borrow_mut();
            market.editor = EditorMode::Closed;
            market.pending = Some(state.runtime.dispatch(MarketIntent::RefreshOrders));
        }
        state.advance_trade_prompt(ui);
        assert!(first(ui).blocked.contains("Waiting"));
        yes(ui);
        assert!(state.market.borrow().sales.entries.is_empty());
        assert!(!first(ui).item.is_empty());
        state.market.borrow_mut().pending = None;
        state.advance_trade_prompt(ui);
        assert!(first(ui).blocked.is_empty());
    }

    #[test]
    fn delayed_cue_cannot_substitute_another_listing_after_manual_sale() {
        let original = OrderRow {
            order_id: "a".into(),
            name: Some("Part A".into()),
            quantity: 5,
            per_trade: 1,
            platinum: 10,
            ..Default::default()
        };
        let manual = VecDeque::from([ManualSale {
            order: original,
            profile: 4,
            account: 5,
            at: 100,
        }]);
        let cue = TradeSale {
            sequence: 1,
            at: 99,
            known_order_ids: Some(vec!["a".into(), "b".into()].into()),
            profile_generation: 4,
            account_generation: 5,
            offered: vec![("Part A".into(), 3), ("Part B".into(), 1)],
            platinum: 30,
        };
        let current = vec![
            OrderRow {
                order_id: "a".into(),
                name: Some("Part A".into()),
                quantity: 2,
                per_trade: 1,
                platinum: 99,
                ..Default::default()
            },
            OrderRow {
                order_id: "b".into(),
                name: Some("Part B".into()),
                quantity: 1,
                per_trade: 1,
                platinum: 30,
                ..Default::default()
            },
        ];
        assert_eq!(
            match_sale(&cue.offered, cue.platinum, &current)
                .unwrap()
                .0
                .order_id,
            "b"
        );
        assert!(manual_conflicts(&cue, &manual));
        let unrelated = TradeSale {
            offered: vec![("Part B".into(), 1)],
            ..cue.clone()
        };
        assert!(!manual_conflicts(&unrelated, &manual));
        let later = TradeSale { at: 101, ..cue };
        assert!(!manual_conflicts(&later, &manual));
    }

    #[test]
    fn repeated_manual_sales_keep_earlier_compatible_terms() {
        crate::test_support::set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new());
        let shell = Shell::new(
            Runtime::start(fake.backends()).unwrap(),
            ShellOptions::default(),
        )
        .unwrap();
        let state = &shell.state;
        let mut order = OrderRow {
            order_id: "a".into(),
            name: Some("Part A".into()),
            quantity: 4,
            per_trade: 1,
            platinum: 10,
            ..Default::default()
        };
        for quantity in [4, 3, 2] {
            order.quantity = quantity;
            state.record_manual_sale(&order, (4, 5));
        }
        assert_eq!(state.trade_prompts.borrow().manual_sales.len(), 3);
        let at = state
            .trade_prompts
            .borrow()
            .manual_sales
            .front()
            .unwrap()
            .at;
        let cue = TradeSale {
            sequence: 1,
            at,
            known_order_ids: Some(vec!["a".into(), "b".into()].into()),
            profile_generation: 4,
            account_generation: 5,
            offered: vec![("Part A".into(), 3), ("Part B".into(), 1)],
            platinum: 30,
        };
        let mut slices = state.slices.borrow_mut();
        let market = Arc::make_mut(&mut slices.market);
        market.link = LinkState::Linked;
        market.fetched_at = Some(1);
        order.quantity = 1;
        market.orders = vec![
            order,
            OrderRow {
                order_id: "b".into(),
                name: Some("Part B".into()),
                quantity: 1,
                per_trade: 1,
                platinum: 30,
                ..Default::default()
            },
        ]
        .into();
        assert_eq!(
            match_sale(&cue.offered, cue.platinum, &market.orders)
                .unwrap()
                .0
                .order_id,
            "b"
        );
        assert!(
            state
                .match_trade(&cue, &slices, &state.trade_prompts.borrow().manual_sales)
                .is_none()
        );
        let unrelated = TradeSale {
            offered: vec![("Part B".into(), 1)],
            ..cue.clone()
        };
        assert!(
            state
                .match_trade(
                    &unrelated,
                    &slices,
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_some()
        );
        let last_manual_at = state.trade_prompts.borrow().manual_sales.back().unwrap().at;
        let later = TradeSale {
            at: last_manual_at + 1,
            ..cue
        };
        assert!(
            state
                .match_trade(&later, &slices, &state.trade_prompts.borrow().manual_sales)
                .is_some()
        );
    }

    #[test]
    fn cue_identity_and_unloaded_timestamp_reject_replacements() {
        let mut order = OrderRow {
            order_id: "old".into(),
            updated_at: Some(100),
            ..Default::default()
        };
        let mut cue = TradeSale {
            sequence: 1,
            at: 100,
            profile_generation: 1,
            account_generation: 2,
            known_order_ids: Some(vec!["old".into()].into()),
            offered: vec![],
            platinum: 1,
        };
        assert!(!listing_existed_at_trade(&order, &cue));
        order.updated_at = Some(99);
        assert!(listing_existed_at_trade(&order, &cue));
        order.order_id = "replacement".into();
        assert!(!listing_existed_at_trade(&order, &cue));
        cue.known_order_ids = None;
        order.updated_at = Some(100);
        assert!(!listing_existed_at_trade(&order, &cue));
        order.updated_at = None;
        assert!(!listing_existed_at_trade(&order, &cue));
        order.updated_at = Some(99);
        assert!(listing_existed_at_trade(&order, &cue));
        order.updated_at = Some(101);
        assert!(!listing_existed_at_trade(&order, &cue));
    }

    #[test]
    fn prompts_survive_navigation_and_queue_only_once_after_yes() {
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
            market.orders = vec![OrderRow {
                order_id: "fixture".into(),
                item_id: "item".into(),
                name: Some("Fixture Part".into()),
                side: OrderSide::Sell,
                quantity: 2,
                per_trade: 1,
                platinum: 10,
                ..Default::default()
            }]
            .into();
        }
        let cue = TradeSale {
            sequence: 1,
            at: u64::MAX,
            profile_generation: 4,
            account_generation: 5,
            known_order_ids: Some(vec!["fixture".into()].into()),
            offered: vec![("Fixture Part".into(), 1)],
            platinum: 10,
        };
        let read = state.runtime.dispatch(MarketIntent::RefreshOrders);
        state.market.borrow_mut().pending = Some(read);
        Arc::make_mut(&mut state.slices.borrow_mut().market).fetched_at = None;
        state.receive_trade_sales(std::slice::from_ref(&cue));
        state.advance_trade_prompt(ui);
        assert_eq!(state.trade_prompts.borrow().pending.len(), 1);
        Arc::make_mut(&mut state.slices.borrow_mut().market).fetched_at = Some(1);
        state.advance_trade_prompt(ui);
        assert!(first(ui).blocked.contains("Waiting"));
        state.market.borrow_mut().pending = None;
        state.advance_trade_prompt(ui);
        assert!(first(ui).question.contains("Expect 1 left"));
        screenshot_if_requested(ui);
        ui.window().take_snapshot().unwrap();
        let title_close =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Close")
                .next()
                .unwrap();
        let header =
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, "Trade detected")
                .next()
                .unwrap();
        assert!(
            header.absolute_position().y
                >= title_close.absolute_position().y + title_close.size().height
        );
        assert_waiting_actions_keep_prompt(state, ui);
        ui.set_page(crate::view::Page::Market.index() as i32);
        assert!(!first(ui).item.is_empty());
        assert!(state.market.borrow().sales.entries.is_empty());
        yes(ui);
        yes(ui);
        assert_eq!(state.market.borrow().sales.entries[0].quantity, 1);
        state.receive_trade_sales(&[cue]);
        state.advance_trade_prompt(ui);
        assert!(first(ui).item.is_empty());
        state.trade_prompts.borrow_mut().cooldown = false;
        state.receive_trade_sales(&[TradeSale {
            sequence: 2,
            at: u64::MAX,
            profile_generation: 4,
            account_generation: 5,
            known_order_ids: Some(vec!["fixture".into()].into()),
            offered: vec![("Fixture Part".into(), 1)],
            platinum: 10,
        }]);
        state.advance_trade_prompt(ui);
        assert!(first(ui).question.contains("close this listing"));
        dismiss(ui);
        assert!(first(ui).item.is_empty());
        assert_eq!(state.market.borrow().sales.entries[0].quantity, 1);
        state.trade_prompts.borrow_mut().cooldown = false;
        state.receive_trade_sales(&[TradeSale {
            sequence: 3,
            at: u64::MAX,
            profile_generation: 4,
            account_generation: 5,
            known_order_ids: Some(vec!["fixture".into()].into()),
            offered: vec![("Fixture Part".into(), 1)],
            platinum: 10,
        }]);
        state.advance_trade_prompt(ui);
        assert!(!first(ui).item.is_empty());
        let order = state.slices.borrow().market.orders[0].clone();
        state.queue_bound_sale(ui, &order, 1, 1, true);
        assert!(first(ui).item.is_empty());
        yes(ui);
        assert_eq!(state.market.borrow().sales.entries[0].quantity, 2);
        let at = state.trade_prompts.borrow().manual_sales.back().unwrap().at;
        let delayed = TradeSale {
            sequence: 4,
            at,
            profile_generation: 4,
            account_generation: 5,
            known_order_ids: Some(vec!["fixture".into()].into()),
            offered: vec![("Fixture Part".into(), 1), ("Goopolla (S)".into(), 1)],
            platinum: 10,
        };
        assert!(
            state
                .match_trade(
                    &delayed,
                    &state.slices.borrow(),
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_none()
        );
        state.market.borrow_mut().sales = Default::default();
        std::sync::Arc::make_mut(
            &mut std::sync::Arc::make_mut(&mut state.slices.borrow_mut().market).orders,
        )[0]
        .quantity = 1;
        assert!(
            state
                .match_trade(
                    &delayed,
                    &state.slices.borrow(),
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_none()
        );
        // The sold listing may have disappeared while an unrelated extra remains listed.
        let saved_order = state.slices.borrow().market.orders[0].clone();
        std::sync::Arc::make_mut(&mut state.slices.borrow_mut().market).orders = vec![OrderRow {
            order_id: "fish".into(),
            name: Some("Goopolla".into()),
            subtype: Some("small".into()),
            quantity: 1,
            per_trade: 1,
            platinum: 10,
            ..Default::default()
        }]
        .into();
        assert!(
            state
                .match_trade(
                    &delayed,
                    &state.slices.borrow(),
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_none()
        );
        std::sync::Arc::make_mut(&mut state.slices.borrow_mut().market).orders =
            vec![saved_order].into();
        let newer = TradeSale {
            at: at + 1,
            ..delayed
        };
        assert!(
            state
                .match_trade(
                    &newer,
                    &state.slices.borrow(),
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_some()
        );
        std::sync::Arc::make_mut(
            &mut std::sync::Arc::make_mut(&mut state.slices.borrow_mut().market).orders,
        )[0]
        .updated_at = Some((at + 2) as i64);
        assert!(
            state
                .match_trade(
                    &newer,
                    &state.slices.borrow(),
                    &state.trade_prompts.borrow().manual_sales
                )
                .is_none()
        );
    }
}

#[cfg(test)]
#[path = "trade_prompt_rank_tests.rs"]
mod rank_tests;
