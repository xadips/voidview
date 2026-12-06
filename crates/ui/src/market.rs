use crate::{MainWindow, MarketListing};
use runtime::SecretBacking;
use runtime::market::{LinkState, MarketSlice};
use slint::{Model, ModelRc, VecModel};
use warframe_status::Presence;

fn presence_name(status: Option<Presence>) -> &'static str {
    match status {
        None => "Offline",
        Some(Presence::Online) => "Online",
        Some(Presence::Ingame) => "In game",
        Some(Presence::Invisible) => "Invisible",
    }
}

pub(crate) fn update(
    ui: &MainWindow,
    slice: &MarketSlice,
    selected: (&str, &str),
    busy: bool,
    confirmation: bool,
    result: &str,
) {
    let (selected_order, selected_listing) = selected;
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
        4
    } else {
        match slice.presence.wanted {
            None => 0,
            Some(Presence::Online) => 1,
            Some(Presence::Ingame) => 2,
            Some(Presence::Invisible) => 3,
        }
    });
    update_orders_and_listings(ui, slice, selected_order, selected_listing, confirmation);
}

fn update_orders_and_listings(
    ui: &MainWindow,
    slice: &MarketSlice,
    selected_order: &str,
    selected_listing: &str,
    confirmation: bool,
) {
    let search = ui.get_market_listing_search().to_lowercase();
    let mut listings: Vec<_> = vec![MarketListing {
        id: "".into(),
        label: "Choose an item".into(),
    }];
    listings.extend(
        slice
            .listable_details
            .iter()
            .filter(|row| row.name.to_lowercase().contains(search.trim()))
            .map(|row| {
                let rank = row.rank.map_or(String::new(), |n| format!(" · rank {n}"));
                MarketListing {
                    id: row.row_id.clone().into(),
                    label: format!("{}{rank} · {} owned", row.name, row.quantity).into(),
                }
            }),
    );
    let selected = listings
        .iter()
        .position(|row| row.id.as_str() == selected_listing)
        .map_or(0, |n| n as i32);
    let labels: Vec<_> = listings.iter().map(|row| row.label.clone()).collect();
    let current_labels = ui.get_market_listing_labels();
    if current_labels.row_count() != labels.len()
        || labels
            .iter()
            .enumerate()
            .any(|(index, label)| current_labels.row_data(index).as_ref() != Some(label))
    {
        ui.set_market_listing_labels(ModelRc::new(VecModel::from(labels)));
    }
    let current_listings = ui.get_market_listings();
    if current_listings.row_count() != listings.len()
        || listings.iter().enumerate().any(|(index, row)| {
            current_listings
                .row_data(index)
                .is_none_or(|old| old.id != row.id || old.label != row.label)
        })
    {
        ui.set_market_listings(ModelRc::new(VecModel::from(listings)));
    }
    ui.set_market_selected_listing(selected);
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
