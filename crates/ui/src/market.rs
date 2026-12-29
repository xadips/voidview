use crate::MainWindow;
use runtime::SecretBacking;
use runtime::market::{LinkState, MarketSlice};
use warframe_status::Presence;

fn presence_name(status: Option<Presence>) -> &'static str {
    match status {
        None => "Unconfirmed",
        Some(Presence::Online) => "Online",
        Some(Presence::Ingame) => "In game",
        Some(Presence::Invisible) => "Offline",
    }
}

pub(crate) fn update(
    ui: &MainWindow,
    slice: &MarketSlice,
    selected_order: &str,
    busy: bool,
    confirmation: bool,
    result: &str,
) {
    let linked = slice.link == LinkState::Linked;
    ui.set_market_linked(linked);
    ui.set_market_can_sign_out(slice.link != LinkState::Unlinked || slice.clear_failed);
    ui.set_market_busy(busy);
    let link = match slice.link {
        LinkState::Unlinked => "Signed out",
        LinkState::Linked => "Account linked",
        LinkState::NeedsRelink => "Account needs linking again",
    };
    let backing = match slice.backing {
        Some(SecretBacking::Keyring) => "OS keyring",
        Some(SecretBacking::Session) => "Session only",
        None => "Storage unavailable",
    };
    let note = slice.backing_note.as_deref().unwrap_or("");
    let warning = if slice.clear_failed {
        " Could not confirm saved account removal; retry CLEAR ACCOUNT. It may return after restart."
    } else {
        ""
    };
    ui.set_market_account(format!("{link} · {backing}. {note}{warning}").into());
    ui.set_market_result(result.into());
    let wanted = presence_name(slice.presence.wanted);
    let committed = presence_name(slice.presence.status);
    ui.set_market_presence_name(committed.into());
    let follow = if slice.presence.auto {
        " · following game"
    } else {
        ""
    };
    let pending = if slice.presence.status != slice.presence.wanted {
        " · not yet confirmed"
    } else {
        ""
    };
    ui.set_market_presence(
        format!("Presence: {committed} · requested {wanted}{follow}{pending}").into(),
    );
    ui.set_market_presence_index(if slice.presence.auto {
        3
    } else {
        match slice.presence.wanted {
            None => -1,
            Some(Presence::Online) => 1,
            Some(Presence::Ingame) => 2,
            Some(Presence::Invisible) => 0,
        }
    });
    update_orders(ui, slice, selected_order, confirmation);
}

fn update_orders(ui: &MainWindow, slice: &MarketSlice, selected_order: &str, confirmation: bool) {
    ui.set_market_selected_order(selected_order.into());
    ui.set_market_can_lower(
        slice
            .orders
            .iter()
            .any(|row| row.order_id == selected_order && crate::market_orders::can_lower(row)),
    );
    ui.set_market_confirm_remove(confirmation);
}

pub(crate) fn positive(value: &str, maximum: u32) -> Option<u32> {
    value
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=maximum).contains(n))
}
