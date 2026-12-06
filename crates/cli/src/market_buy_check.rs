//! The buy variant of `check market-orders`: one hidden 1 platinum buy order, created and removed,
//! each after the user's yes. The report holds fixed stage names and failure categories only.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use backends::Monitor;
use platform::paths::Paths;
use runtime::market::{BuyOrderRequest, LinkState, MarketIntent, OrderSide};

use crate::check::{
    Failure, Flow, MARKET_TIMEOUT, MarketReport, OrderPort, RuntimePort, Verdict,
    default_result_path, market_report, write_check_report,
};
use crate::commands::with_session;
use crate::prompt;

/// The price of the test buy order: the lowest the market takes, hidden besides.
pub const BUY_PRICE: u32 = 1;

/// What the buy variant of the market check needs from the runtime.
pub trait BuyPort {
    /// Reads the orders and the item table, then resolves `item` to the name it was found as.
    fn load(&mut self, item: &str) -> Result<String, Failure>;
    fn known_orders(&self) -> HashSet<String>;
    /// Creates one hidden 1 platinum buy order for one copy of the resolved item.
    fn create(&mut self) -> Result<(), Failure>;
    /// The buy order created for the resolved item since `before`.
    fn find_created(&self, before: &HashSet<String>) -> Option<String>;
    fn remove(&mut self, order_id: &str) -> Result<(), Failure>;
}

/// Create and remove one hidden buy order, asking before each write. A buy needs a linked
/// account and nothing held, so the item is named by the user. After a create the order is always
/// offered for removal.
pub fn run_buy_flow(
    port: &mut dyn BuyPort,
    item: &str,
    confirm: &mut dyn FnMut(&str) -> bool,
    say: &mut dyn FnMut(&str),
) -> Flow {
    let mut flow = Flow {
        steps: Vec::new(),
        outcome: Verdict::Ok,
        reason: None,
        left_behind: false,
    };
    let started = Instant::now();
    let name = match port.load(item) {
        Ok(name) => {
            flow.step("load_orders", started, Ok(()));
            name
        }
        Err(failure) => {
            say(&format!(
                "cannot prepare the buy order: {}",
                failure.message
            ));
            flow.step("load_orders", started, Err(failure.kind));
            return flow.end(Verdict::Failed, Some(failure.kind));
        }
    };
    say(&format!("test item: {name}"));

    let started = Instant::now();
    if !confirm(&format!(
        "Create ONE hidden buy order for 1 x {name} at {BUY_PRICE} platinum on your warframe.market account?"
    )) {
        flow.step("create_buy", started, Err("declined"));
        return flow.end(Verdict::Aborted, Some("declined"));
    }
    let before = port.known_orders();
    if let Err(failure) = port.create() {
        say(&format!("create failed: {}", failure.message));
        flow.step("create_buy", started, Err(failure.kind));
        return flow.end(Verdict::Failed, Some(failure.kind));
    }
    flow.step("create_buy", started, Ok(()));
    flow.left_behind = true;
    let Some(order) = port.find_created(&before) else {
        say(
            "the order was created but could not be identified: look for a hidden buy order for the test item on warframe.market and remove it",
        );
        return flow.end(Verdict::Failed, Some("created_order_not_found"));
    };

    let mut failure: Option<&'static str> = None;
    let mut declined = false;
    for attempt in 0..2 {
        let started = Instant::now();
        let question = if attempt == 0 {
            "Remove the test buy order now?"
        } else {
            "The removal failed. Try removing the test buy order again?"
        };
        if !confirm(question) {
            flow.step("remove", started, Err("declined"));
            declined = true;
            break;
        }
        match port.remove(&order) {
            Ok(()) => {
                flow.step("remove", started, Ok(()));
                flow.left_behind = false;
                break;
            }
            Err(error) => {
                say(&format!("remove failed: {}", error.message));
                flow.step("remove", started, Err(error.kind));
                failure.get_or_insert(error.kind);
            }
        }
    }
    if flow.left_behind {
        say(
            "WARNING: a hidden buy order for the test item may still be on your warframe.market account at 1 platinum. Remove it there.",
        );
    }
    match (failure, declined) {
        (Some(kind), _) => flow.end(Verdict::Failed, Some(kind)),
        (None, true) => flow.end(Verdict::Aborted, Some("declined")),
        (None, false) => flow,
    }
}

/// The report of a buy check: the same shape as the sell check, under its own name.
pub fn buy_report(unix: u64, flow: &Flow) -> MarketReport {
    MarketReport {
        check: "market-orders-buy",
        ..market_report(unix, flow)
    }
}

struct BuyRuntimePort<'a> {
    inner: RuntimePort<'a>,
    option: Option<runtime::market::MarketItemOption>,
}

impl BuyPort for BuyRuntimePort<'_> {
    fn load(&mut self, item: &str) -> Result<String, Failure> {
        match self.inner.session.slices().market.link {
            LinkState::Linked => {}
            LinkState::Unlinked => {
                return Err(Failure {
                    kind: "not_linked",
                    message:
                        "no warframe.market account is linked (voidview-cli market sign-in <email>)"
                            .into(),
                });
            }
            LinkState::NeedsRelink => {
                return Err(Failure {
                    kind: "needs_relink",
                    message: "the stored warframe.market token was refused; sign in again".into(),
                });
            }
        }
        self.inner.intent(MarketIntent::RefreshOrders)?;
        let wanted = item.trim().to_lowercase();
        let slice = self.inner.session.slices().market;
        let found = slice
            .item_options
            .iter()
            .find(|option| option.name.to_lowercase() == wanted)
            .cloned()
            .ok_or_else(|| Failure {
                kind: "no_such_item",
                message: format!("warframe.market has no orderable item named {item:?}"),
            })?;
        let name = found.name.clone();
        self.option = Some(found);
        Ok(name)
    }

    fn known_orders(&self) -> HashSet<String> {
        OrderPort::known_orders(&self.inner)
    }

    fn create(&mut self) -> Result<(), Failure> {
        let option = self.option.clone().ok_or_else(|| Failure {
            kind: "no_such_item",
            message: "no item was resolved".into(),
        })?;
        self.inner
            .intent(MarketIntent::CreateBuyOrder(BuyOrderRequest {
                item_id: option.item_id,
                rank: option.max_rank.map(|_| 0),
                subtype: option.subtypes.first().cloned(),
                per_trade: option.per_trade,
                platinum: BUY_PRICE,
                quantity: 1,
                visible: false,
            }))?;
        // The write reports success once warframe.market answers; the order list follows it.
        self.inner.intent(MarketIntent::RefreshOrders)
    }

    fn find_created(&self, before: &HashSet<String>) -> Option<String> {
        let id = &self.option.as_ref()?.item_id;
        self.inner
            .session
            .slices()
            .market
            .orders
            .iter()
            .find(|order| {
                order.side == OrderSide::Buy
                    && &order.item_id == id
                    && !before.contains(&order.order_id)
            })
            .map(|order| order.order_id.clone())
    }

    fn remove(&mut self, order_id: &str) -> Result<(), Failure> {
        OrderPort::remove(&mut self.inner, order_id)
    }
}

pub fn run(
    paths: &Paths,
    offline: bool,
    item: Option<&str>,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    if offline {
        return Err(
            "check market-orders --buy needs the network; run it without --offline".to_owned(),
        );
    }
    let Some(item) = item else {
        return Err(
            "check market-orders --buy needs --item NAME: the item to place the test buy order for"
                .to_owned(),
        );
    };
    with_session(paths, offline, Monitor::Idle, |session| {
        let timeout = timeout.unwrap_or(MARKET_TIMEOUT);
        session.wait_startup(timeout);
        println!(
            "check market-orders --buy: one hidden 1 platinum buy order, created and removed, each after your yes"
        );
        let flow = {
            let mut port = BuyRuntimePort {
                inner: RuntimePort { session, timeout },
                option: None,
            };
            run_buy_flow(
                &mut port,
                item,
                &mut |question| prompt::confirm(question),
                &mut |line| println!("{line}"),
            )
        };
        for step in &flow.steps {
            println!(
                "  {}: {}{}",
                step.name,
                if step.ok { "ok" } else { "not done" },
                step.reason
                    .map_or_else(String::new, |reason| format!(" ({reason})"))
            );
        }
        let unix = ::platform::unix_now().unwrap_or(0);
        let report = buy_report(unix, &flow);
        let path = result.unwrap_or_else(|| default_result_path(paths, "market-orders-buy", unix));
        write_check_report(&path, &report)?;
        println!("result written to {}", path.display());
        match flow.outcome {
            Verdict::Ok => Ok(()),
            Verdict::Aborted => {
                Err("check market-orders --buy was not completed (declined)".to_owned())
            }
            Verdict::Failed => Err(format!(
                "check market-orders --buy failed ({}); see the result file",
                flow.reason.unwrap_or("other")
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeBuy {
        calls: Vec<&'static str>,
        order: HashSet<String>,
    }

    impl BuyPort for FakeBuy {
        fn load(&mut self, item: &str) -> Result<String, Failure> {
            self.calls.push("load");
            Ok(item.to_owned())
        }
        fn known_orders(&self) -> HashSet<String> {
            self.order.clone()
        }
        fn create(&mut self) -> Result<(), Failure> {
            self.calls.push("create");
            self.order.insert("created".into());
            Ok(())
        }
        fn find_created(&self, before: &HashSet<String>) -> Option<String> {
            self.order.difference(before).next().cloned()
        }
        fn remove(&mut self, order_id: &str) -> Result<(), Failure> {
            assert_eq!(order_id, "created");
            self.calls.push("remove");
            Ok(())
        }
    }

    #[test]
    fn the_buy_flow_asks_before_each_write_and_leaves_nothing() {
        let mut port = FakeBuy::default();
        let mut questions = Vec::new();
        let flow = run_buy_flow(
            &mut port,
            "Serration",
            &mut |question| {
                questions.push(question.to_owned());
                true
            },
            &mut |_| {},
        );
        assert_eq!(flow.outcome, Verdict::Ok);
        assert!(!flow.left_behind);
        assert_eq!(port.calls, ["load", "create", "remove"]);
        assert_eq!(questions.len(), 2);
        assert!(questions[0].contains("hidden buy order") && questions[0].contains("1 platinum"));
        let report = buy_report(1, &flow);
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("market-orders-buy"));
        assert!(!json.contains("Serration") && !json.contains("created"));
    }

    #[test]
    fn declining_the_buy_sends_nothing_and_declining_removal_says_it_was_left() {
        let mut port = FakeBuy::default();
        let flow = run_buy_flow(&mut port, "Serration", &mut |_| false, &mut |_| {});
        assert_eq!(flow.outcome, Verdict::Aborted);
        assert_eq!(port.calls, ["load"]);

        let mut port = FakeBuy::default();
        let mut answers = [true, false].into_iter();
        let flow = run_buy_flow(
            &mut port,
            "Serration",
            &mut |_| answers.next().unwrap(),
            &mut |_| {},
        );
        assert_eq!(flow.outcome, Verdict::Aborted);
        assert!(flow.left_behind);
        assert_eq!(port.calls, ["load", "create"]);
    }
}

/// `check market-orders`, with `--buy` choosing the buy variant.
pub fn dispatch(
    paths: &Paths,
    offline: bool,
    (item, buy): (Option<&str>, bool),
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    if buy {
        run(paths, offline, item, result, timeout)
    } else {
        crate::check::market_orders(paths, offline, item, result, timeout)
    }
}
