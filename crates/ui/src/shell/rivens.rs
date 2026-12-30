use std::collections::BTreeMap;
use std::rc::Rc;

use runtime::collection::{CollectionIntent, RefreshState};
use runtime::overlay::OverlayScanStatus;
use runtime::rivens::data::{
    Assessment, Grade, Polarity, Ungraded,
    analysis::stat_name,
    formula::Unit,
    sheet::{SheetTab, abbreviation_tags},
};
use runtime::rivens::{
    DATA_MAX_AGE, DataStatus, OwnedRiven, RivensIntent, RivensQuery, RivensSlice,
};
use slint::ModelRc;

use super::{Page, State};
use crate::{MainWindow, RivenCard, RivenStat};

const PAGE_SIZE: usize = 20;
const GRADES: [Grade; 11] = [
    Grade::S,
    Grade::APlus,
    Grade::A,
    Grade::AMinus,
    Grade::BPlus,
    Grade::B,
    Grade::BMinus,
    Grade::CPlus,
    Grade::C,
    Grade::CMinus,
    Grade::F,
];

fn public_stat_label(abbreviation: &str, tab: SheetTab) -> String {
    if abbreviation == "ELEMENT" {
        return "Elemental Damage".into();
    }
    let melee = tab == SheetTab::Melee;
    let tags = abbreviation_tags(abbreviation);
    // DMG lists both the firearm and melee tags. Other multi-tag abbreviations share a name.
    let tag = if melee && abbreviation == "DMG" {
        tags.get(1)
    } else {
        tags.first()
    };
    tag.map_or_else(|| abbreviation.to_owned(), |tag| stat_name(tag, melee))
}

fn public_weapon_label(weapon: &str) -> String {
    let mut word_start = true;
    let mut label = String::with_capacity(weapon.len());
    for character in weapon.chars() {
        if word_start {
            label.extend(character.to_uppercase());
        } else {
            label.push(character);
        }
        word_start = character.is_whitespace();
    }
    label
}

fn polarity_display(polarity: &Polarity) -> &'static str {
    match polarity {
        Polarity::Madurai => "V · Madurai",
        Polarity::Vazarin => "D · Vazarin",
        Polarity::Naramon => "− · Naramon",
        Polarity::Other(_) => "",
    }
}

fn card(owned: &OwnedRiven) -> RivenCard {
    let riven = &owned.riven;
    let verdict = match &riven.assessment {
        Assessment::Graded(verdict) => format!("Community build fit: {}", verdict.rating.label()),
        Assessment::Ungraded(reason) => match reason {
            Ungraded::NoSheet => "Community build fit unavailable: sheet not loaded".into(),
            Ungraded::UnknownWeapon => "Community build fit unavailable: weapon unknown".into(),
            Ungraded::NotInSheet => "Community build fit unavailable: weapon not in sheet".into(),
        },
    };
    let stats: Vec<RivenStat> = riven
        .stats
        .iter()
        .map(|stat| {
            let value = stat.displayed.map_or_else(
                || "value unavailable".to_owned(),
                |shown| {
                    let value = match shown.unit {
                        Unit::Percent => format!("{:+.1}%", shown.value),
                        Unit::Flat => format!("{:+.1}", shown.value),
                        Unit::Count => format!("{:+.0}", shown.value),
                        Unit::Multiplier => format!("x{:.2}", shown.value),
                    };
                    if riven.disposition_known {
                        value
                    } else {
                        format!("estimated {value}")
                    }
                },
            );
            let text = format!("{value} {}", stat.name);
            let quality = if stat.curse {
                1.0 - stat.roll
            } else {
                stat.roll
            }
            .clamp(0.0, 1.0);
            RivenStat {
                text: text.clone().into(),
                grade: stat.grade.label().into(),
                curse: stat.curse,
                quality,
                accessible_detail: format!(
                    "{text}, {}, grade {}, roll quality {:.0} percent; quality scale runs from low on the left to high on the right",
                    if stat.curse { "negative" } else { "positive" },
                    stat.grade,
                    quality * 100.0
                )
                .into(),
            }
        })
        .collect();
    let details = stats
        .iter()
        .map(|stat| format!("{} · grade {}", stat.text, stat.grade))
        .collect::<Vec<_>>()
        .join("\n");
    let polarity_mark = polarity_display(&riven.polarity);
    let rank = riven
        .rank
        .map_or_else(|| "unavailable".to_owned(), |rank| rank.to_string());
    RivenCard {
        weapon: owned.weapon_label().into(),
        title_affix: riven.title_affix.clone().unwrap_or_default().into(),
        polarity_mark: polarity_mark.into(),
        grade_summary: format!("Roll strength: {} · {verdict}", riven.roll_grade).into(),
        summary: format!("Rank {rank} · {} rerolls", riven.rerolls).into(),
        details: details.into(),
        lines: i32::try_from(riven.stats.len()).unwrap_or(i32::MAX),
        stats: ModelRc::new(slint::VecModel::from(stats)),
    }
}

fn source_status(name: &str, status: &DataStatus, now: u64) -> String {
    let held = if status.fetched_unix.is_some() {
        "available"
    } else {
        "unavailable"
    };
    let refresh = if status.refreshing {
        ", refreshing"
    } else if status.loading {
        ", loading"
    } else if status.error.is_some() {
        ", refresh failed"
    } else if status.refreshed {
        ", refresh succeeded"
    } else {
        ""
    };
    let stale = if status
        .fetched_unix
        .is_some_and(|at| now.saturating_sub(at) >= DATA_MAX_AGE)
    {
        ", stale"
    } else {
        ""
    };
    format!("{name} {held}{stale}{refresh}")
}

fn source_detail(name: &str, unit: &str, status: &DataStatus, now: u64) -> String {
    let fetched = status.fetched_unix.map_or_else(
        || "no saved copy".to_owned(),
        |at| format!("fetched {} ago", crate::view::age(now, at)),
    );
    let attempt = status.attempt_unix.map_or_else(
        || "no refresh attempt recorded".to_owned(),
        |at| format!("last attempt {} ago", crate::view::age(now, at)),
    );
    format!(
        "{} · {} {unit} · {fetched} · {attempt}",
        source_status(name, status, now),
        status.entries
    )
}

impl State {
    pub(super) fn refresh_rivens_page(&self, ui: &MainWindow, slices: &runtime::Slices, now: u64) {
        if ui.get_page() == Page::Rivens.index() as i32 || !slices.rivens.inventory {
            self.refresh_rivens(
                ui,
                &slices.rivens,
                super::freshness::inventory_display_state(slices),
                now,
            );
        }
    }

    pub(super) fn refresh_overlay_scan(&self, ui: &MainWindow) {
        let slices = self.slices.borrow();
        let setup = &slices.setup;
        let can_scan = setup.mode.policy().capture_screen
            && (setup.preferences.riven_overlay
                || setup.preferences.relic_overlay
                || setup.preferences.kiosk_overlay)
            && slices.health.game_running;
        ui.set_overlay_can_scan(can_scan);
        let scan_status = if !setup.mode.policy().capture_screen {
            "Select Overlay or Full access in Settings to scan the screen."
        } else if !setup.preferences.riven_overlay
            && !setup.preferences.relic_overlay
            && !setup.preferences.kiosk_overlay
        {
            "Enable an overlay in Settings to scan the screen."
        } else if !slices.health.game_running {
            "Start Warframe to scan the screen."
        } else if slices.overlay_scan.requested_at.is_none() {
            "Open a supported screen and scan it."
        } else if slices.overlay_scan_status.sequence != slices.overlay_scan.sequence
            || slices.overlay_scan_status.generation != slices.overlay_scan.generation
        {
            "Scan requested. Return to Warframe."
        } else {
            match slices.overlay_scan_status.status {
                OverlayScanStatus::Idle => "Open a supported screen and scan it.",
                OverlayScanStatus::NoGame => "Start Warframe to scan the screen.",
                OverlayScanStatus::WaitingForWindow => {
                    "Waiting for the game window. Return to Warframe."
                }
                OverlayScanStatus::WindowUnavailable => {
                    "The game window was unavailable. Return to Warframe and scan again."
                }
                OverlayScanStatus::Scanning => "Scanning the game screen.",
                OverlayScanStatus::NoSupportedScreen => {
                    "No supported overlay screen found. Open one and scan again."
                }
                OverlayScanStatus::InterfaceUnavailable => {
                    "Set Warframe's Interface to Full and scan again."
                }
                OverlayScanStatus::ModelUnavailable => "Recognition models are unavailable.",
                OverlayScanStatus::CaptureUnavailable if slices.health.portal_capture.is_some() => {
                    "Could not capture the game window. Check window sharing in Settings."
                }
                OverlayScanStatus::CaptureUnavailable => "Could not capture the game window.",
                OverlayScanStatus::RewardPlacementUnavailable => {
                    "Relic screen recognized; overlay placement unavailable."
                }
                OverlayScanStatus::KioskPlacementUnavailable => {
                    "Kiosk screen recognized; overlay placement unavailable."
                }
                OverlayScanStatus::RivenPlacementUnavailable => {
                    "Riven screen recognized; overlay placement unavailable."
                }
                OverlayScanStatus::UnsupportedLayout => {
                    "The game window size or layout is unsupported."
                }
                OverlayScanStatus::Busy => "A new overlay session started. Scan again if needed.",
                OverlayScanStatus::StartUnavailable => "The overlay could not start the scan.",
                OverlayScanStatus::Current => "The current roll is shown in the overlay.",
                OverlayScanStatus::Comparison => "Both rolls are shown in the overlay.",
                OverlayScanStatus::RivenIncomplete => {
                    "Some Riven text could not be confirmed. Uncertain rolls have no grades."
                }
                OverlayScanStatus::RivenUngraded => {
                    "Some Riven grades need a recognized weapon and rank. Refresh Data in Rivens and scan again."
                }
                OverlayScanStatus::RivenPreview => "The Riven preview is shown in the overlay.",
                OverlayScanStatus::RivenPreviewUngraded => {
                    "The Riven preview is shown. Some grades are unavailable for this card."
                }
                OverlayScanStatus::RivenExpired => {
                    "Riven scan ended. Select Scan Screen to read it again."
                }
                OverlayScanStatus::Reward => "Relic rewards are shown in the overlay.",
                OverlayScanStatus::RelicPickerNeedsFull => {
                    "Select Full access to use owned relic recommendations."
                }
                OverlayScanStatus::RelicPickerNeedsData => {
                    "Refresh inventory and item data to see relic recommendations."
                }
                OverlayScanStatus::RelicPicker => "Relic recommendations are shown in the overlay.",
                OverlayScanStatus::Kiosk => "Ducat kiosk prices are shown in the overlay.",
                OverlayScanStatus::Ambiguous => "The screen could not be identified confidently.",
                OverlayScanStatus::CatalogueUnavailable => {
                    "Relic catalogue is unavailable for relic and kiosk scans."
                }
            }
        };
        ui.set_overlay_scan_status(scan_status.into());
        drop(slices);
    }

    pub(super) fn refresh_rivens(
        &self,
        ui: &MainWindow,
        slice: &RivensSlice,
        inventory: RefreshState,
        now: u64,
    ) {
        ui.set_riven_public_status(
            format!(
                "{} · {}",
                source_status("Export", &slice.export, now),
                source_status("Sheet", &slice.sheet, now)
            )
            .into(),
        );
        let [upgrades, weapons] = slice.export.export_modified_unix;
        let date = |stamp: Option<u64>| {
            stamp.map_or_else(|| "unknown".to_owned(), warframe_acquisition::civil_date)
        };
        ui.set_riven_public_detail(
            format!(
                "{} · upstream upgrades {}, weapons {}\n{}",
                source_detail("Export base values", "weapons", &slice.export, now),
                date(upgrades),
                date(weapons),
                source_detail("44bananas community sheet", "rows", &slice.sheet, now)
            )
            .into(),
        );
        ui.set_riven_can_inventory(self.slices.borrow().setup.mode.policy().acquire_inventory);
        ui.set_riven_public(!slice.inventory);
        let freshness = match inventory {
            RefreshState::Idle => "",
            RefreshState::Running => " · inventory refreshing",
            RefreshState::Failed if slice.inventory => {
                " · inventory refresh failed; retained results may be stale"
            }
            RefreshState::Failed => " · inventory refresh failed",
        };
        if !slice.inventory {
            self.refresh_public_rivens(ui, slice, freshness, inventory == RefreshState::Running);
            return;
        }
        let pages = slice.rows.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.riven_page.get().min(pages - 1);
        self.riven_page.set(page);
        let cards: Vec<_> = slice
            .rows
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(card)
            .collect();
        ui.set_riven_rows(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
        let source = slice.inventory_saved_at.map_or_else(String::new, |at| {
            format!(
                "Saved inventory · captured {} ago · ",
                crate::view::age(now, at)
            )
        });
        ui.set_riven_status(
            format!(
                "{source}{} observed matching of {} readable unveiled{}{}",
                slice.matching,
                slice.total,
                if slice.inventory_complete {
                    ""
                } else {
                    " · inventory incomplete"
                },
                freshness
            )
            .into(),
        );
        let mut pending: Vec<String> = slice
            .veiled
            .iter()
            .map(|stack| {
                format!(
                    "{} {} veiled",
                    stack.count,
                    stack.class.map_or("Companion", |class| class.label())
                )
            })
            .collect();
        let mut revealed = BTreeMap::<&str, usize>::new();
        for entry in slice.revealed.iter() {
            *revealed.entry(entry.riven.class.label()).or_default() += 1;
        }
        pending.extend(
            revealed
                .into_iter()
                .map(|(class, count)| format!("{count} {class} revealed")),
        );
        if !slice.unreadable.is_empty() {
            pending.push(format!("{} unreadable", slice.unreadable.len()));
        }
        ui.set_riven_pending(pending.join(" · ").into());
        ui.set_riven_page_label(
            crate::view::page_range(slice.rows.len(), page, PAGE_SIZE, "roll", "rolls").into(),
        );
        ui.set_riven_can_previous(page > 0);
        ui.set_riven_can_next(page + 1 < pages);
    }

    fn refresh_public_rivens(
        &self,
        ui: &MainWindow,
        slice: &RivensSlice,
        freshness: &str,
        updating: bool,
    ) {
        let needle = slice.query.weapon.to_lowercase();
        let entries: Vec<_> = slice.public_sheet.as_ref().map_or_else(Vec::new, |sheet| {
            sheet
                .entries()
                .iter()
                .filter(|entry| entry.weapon.to_lowercase().contains(&needle))
                .collect()
        });
        let pages = entries.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.riven_page.get().min(pages - 1);
        self.riven_page.set(page);
        let cards: Vec<_> = entries
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(|entry| {
                let builds = entry
                    .builds
                    .iter()
                    .enumerate()
                    .map(|(index, build)| {
                        format!(
                            "Build {}: {}",
                            index + 1,
                            build
                                .slots
                                .iter()
                                .map(|slot| {
                                    slot.options
                                        .iter()
                                        .map(|option| public_stat_label(option, entry.tab))
                                        .collect::<Vec<_>>()
                                        .join(" or ")
                                })
                                .collect::<Vec<_>>()
                                .join(" + ")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let details = if entry.harmless.is_empty() {
                    builds
                } else {
                    format!(
                        "{builds}\nHarmless curses: {}",
                        entry
                            .harmless
                            .iter()
                            .map(|stat| public_stat_label(stat, entry.tab))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                // Public cards are single-column. Reserve wrapped lines for the compact width.
                let lines = details
                    .lines()
                    .map(|line| line.chars().count().div_ceil(85).max(1))
                    .sum::<usize>();
                RivenCard {
                    weapon: public_weapon_label(&entry.weapon).into(),
                    title_affix: "".into(),
                    polarity_mark: "".into(),
                    grade_summary: "".into(),
                    summary: entry.tab.label().into(),
                    details: details.into(),
                    lines: i32::try_from(lines).unwrap_or(i32::MAX),
                    stats: ModelRc::default(),
                }
            })
            .collect();
        ui.set_riven_rows(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
        let instruction = if ui.get_riven_can_inventory() {
            "Refresh inventory"
        } else {
            "Select Full access in Settings and refresh inventory"
        };
        let inventory_status = if updating {
            "Updating inventory…".to_owned()
        } else {
            format!("Inventory unavailable. {instruction}{freshness}")
        };
        ui.set_riven_status(
            format!("{inventory_status} · {} community builds", entries.len()).into(),
        );
        ui.set_riven_pending("".into());
        ui.set_riven_page_label(
            crate::view::page_range(entries.len(), page, PAGE_SIZE, "build", "builds").into(),
        );
        ui.set_riven_can_previous(page > 0);
        ui.set_riven_can_next(page + 1 < pages);
    }

    fn edit_rivens(&self, edit: impl FnOnce(&mut RivensQuery)) {
        let mut query = self.riven_query.borrow_mut();
        edit(&mut query);
        self.riven_page.set(0);
        self.runtime.dispatch(RivensIntent::SetQuery(query.clone()));
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_overlay_scan(move || {
        if let Some(state) = weak.upgrade() {
            let id = state.runtime.dispatch(runtime::OverlayIntent::ScanScreen);
            state.intents.borrow_mut().insert(id, "SCREEN SCAN");
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_riven_search(move |text| {
        if let Some(state) = weak.upgrade() {
            state.edit_rivens(|query| query.weapon = text.to_string());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_riven_grade(move |index| {
        if let Some(state) = weak.upgrade() {
            state.edit_rivens(|query| {
                query.min_grade = usize::try_from(index.saturating_sub(1))
                    .ok()
                    .and_then(|i| GRADES.get(i))
                    .copied()
            });
        }
    });
    for (next, previous) in [(false, true), (true, false)] {
        let weak = Rc::downgrade(state);
        let callback = move || {
            if let Some(state) = weak.upgrade() {
                state.riven_page.set(if next {
                    state.riven_page.get().saturating_add(1)
                } else {
                    state.riven_page.get().saturating_sub(1)
                });
                if let Some(ui) = state.ui.upgrade() {
                    state.refresh(&ui, &[]);
                }
            }
        };
        if previous {
            ui.on_riven_previous(callback);
        } else {
            ui.on_riven_next(callback);
        }
    }
    let weak = Rc::downgrade(state);
    ui.on_riven_refresh_data(move || {
        if let Some(state) = weak.upgrade() {
            state.runtime.dispatch(RivensIntent::RefreshData);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_riven_open_settings(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            let index = crate::view::Page::Setup.index() as i32;
            ui.set_page(index);
            ui.invoke_page_changed(index);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_riven_refresh_inventory(move || {
        if let Some(state) = weak.upgrade() {
            state.runtime.dispatch(CollectionIntent::RefreshInventory);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognized_polarities_have_visible_marks_and_accessible_names() {
        assert_eq!(polarity_display(&Polarity::Madurai), "V · Madurai");
        assert_eq!(polarity_display(&Polarity::Vazarin), "D · Vazarin");
        assert_eq!(polarity_display(&Polarity::Naramon), "− · Naramon");
        assert_eq!(polarity_display(&Polarity::Other("unknown".into())), "");
    }

    #[test]
    fn source_state_reports_refresh_without_exposing_errors() {
        let mut status = DataStatus {
            loading: true,
            refreshing: true,
            ..Default::default()
        };
        assert_eq!(
            source_status("data", &status, 123),
            "data unavailable, refreshing"
        );
        status.loading = false;
        status.refreshing = false;
        status.error = Some("private transport detail".into());
        assert_eq!(
            source_status("data", &status, 123),
            "data unavailable, refresh failed"
        );
        status.fetched_unix = Some(123);
        assert_eq!(
            source_status("data", &status, 123),
            "data available, refresh failed"
        );
        status.error = None;
        status.attempt_unix = Some(120);
        status.entries = 42;
        assert_eq!(source_status("data", &status, 123), "data available");
        let detail = source_detail("data", "rows", &status, 123);
        assert!(detail.contains("42 rows"));
        assert!(detail.contains("fetched"));
        assert!(detail.contains("last attempt"));
        status.refreshed = true;
        assert_eq!(
            source_status("data", &status, 123),
            "data available, refresh succeeded"
        );
        assert_eq!(
            source_status("data", &status, 123 + DATA_MAX_AGE),
            "data available, stale, refresh succeeded"
        );
        status.loading = true;
        status.refreshing = true;
        assert_eq!(
            source_status("data", &status, 123),
            "data available, refreshing"
        );
    }
}
