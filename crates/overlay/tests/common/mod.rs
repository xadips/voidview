//! Scenes and displays shared by the golden tests and the bench example. Everything is plain
//! data: no scrubbed player names, no inventory, no live session.

use capture::{LogicalRect, Scale120};
use overlay::{
    BasketChip, KioskCell, KioskFrame, KioskMastery, KioskMasteryStatus, KioskView, MasteryMark,
    Placement, RewardCardView, RewardView, SetPart,
};

pub struct Display {
    pub name: &'static str,
    pub placement: Placement,
}

/// 1080p, 1440p and 4K fullscreen at scale 1.0, and a windowed game on a 1.5-scale 1706x960
/// output (a 2559x1440 buffer whose game rectangle starts on a half pixel: a fractional
/// `HudFrame`).
pub fn displays() -> Vec<Display> {
    let full = |name, w, h| Display {
        name,
        placement: Placement::new(
            LogicalRect::new(0, 0, w, h),
            Scale120::ONE,
            LogicalRect::new(0, 0, w, h),
        )
        .expect("placement"),
    };
    vec![
        full("1080p", 1920, 1080),
        full("1440p", 2560, 1440),
        full("4k", 3840, 2160),
        Display {
            name: "x1.5",
            placement: Placement::new(
                LogicalRect::new(0, 0, 1706, 960),
                Scale120::new(180).expect("scale"),
                LogicalRect::new(37, 21, 1500, 844),
            )
            .expect("placement"),
        },
    ]
}

pub fn display(name: &str) -> Display {
    displays()
        .into_iter()
        .find(|d| d.name == name)
        .expect("display")
}

fn card(
    name: &str,
    platinum: Option<u32>,
    ducats: Option<u32>,
    owned: u32,
    confidence: f32,
    mastery: Option<MasteryMark>,
) -> RewardCardView {
    RewardCardView {
        name: name.into(),
        platinum,
        ducats,
        owned,
        ownership_verified: false,
        confidence,
        mastery,
    }
}

fn part(name: &str, image: Option<&str>, uses: u32, held: u32, this: bool) -> SetPart {
    SetPart {
        name: name.into(),
        image: image.map(Into::into),
        uses,
        held,
        this,
    }
}

fn reward(
    on_screen: u8,
    cards: Vec<RewardCardView>,
    best_platinum: Option<u8>,
    best_ducats: Option<u8>,
    verified: bool,
) -> RewardView {
    RewardView {
        session: 1,
        cards_on_screen: on_screen,
        cards,
        best_platinum,
        best_ducats,
        ownership_verified: verified,
    }
}

/// Reward scenes: `(name, view)`.
pub fn rewards() -> Vec<(&'static str, RewardView)> {
    let set = |this: usize| -> Vec<SetPart> {
        vec![
            part(
                "Lex Prime Blueprint",
                Some("blueprint.png"),
                1,
                0,
                this == 0,
            ),
            part(
                "Lex Prime Barrel",
                Some("lex_prime_barrel.png"),
                1,
                1,
                this == 1,
            ),
            part(
                "Lex Prime Receiver",
                Some("lex_prime_receiver.png"),
                2,
                1,
                this == 2,
            ),
            part("Lex Prime Stock", None, 3, 3, this == 3),
        ]
    };
    vec![
        (
            "reward-1",
            reward(
                1,
                vec![card("Lex Prime Barrel", Some(12), Some(45), 1, 0.97, None)],
                Some(0),
                Some(0),
                true,
            ),
        ),
        (
            "reward-2",
            reward(
                2,
                vec![
                    card("Akbolto Prime Receiver", Some(25), Some(100), 0, 0.96, None),
                    card("Kronen Prime Handle", Some(8), Some(15), 2, 0.64, None),
                ],
                Some(1),
                Some(0),
                true,
            ),
        ),
        (
            "reward-3-mastery",
            reward(
                3,
                vec![
                    card(
                        "Soma Prime Stock",
                        Some(4),
                        Some(25),
                        0,
                        0.99,
                        Some(MasteryMark::Mastered),
                    ),
                    card(
                        "Octavia Prime Neuroptics Blueprint",
                        Some(31),
                        Some(15),
                        1,
                        0.93,
                        Some(MasteryMark::Built {
                            rank: 3,
                            max_rank: 5,
                        }),
                    ),
                    card(
                        "Forma Blueprint",
                        None,
                        None,
                        4,
                        0.98,
                        Some(MasteryMark::InFoundry),
                    ),
                ],
                Some(1),
                Some(0),
                true,
            ),
        ),
        (
            "reward-4-sets",
            reward(
                4,
                vec![
                    card(
                        "Lex Prime Barrel",
                        Some(12),
                        Some(45),
                        1,
                        0.97,
                        Some(MasteryMark::Unmastered {
                            subject: None,
                            parts: set(1),
                            missing: false,
                            completes: false,
                        }),
                    ),
                    card(
                        "Lex Prime Receiver",
                        Some(22),
                        Some(100),
                        0,
                        0.91,
                        Some(MasteryMark::Unmastered {
                            subject: Some("Aklex".into()),
                            parts: set(2),
                            missing: true,
                            completes: false,
                        }),
                    ),
                    card(
                        "Lex Prime Blueprint",
                        Some(5),
                        Some(15),
                        0,
                        0.99,
                        Some(MasteryMark::Unmastered {
                            subject: None,
                            parts: set(0),
                            missing: true,
                            completes: true,
                        }),
                    ),
                    card(
                        "Mesa Prime Systems Blueprint",
                        Some(3),
                        Some(65),
                        0,
                        0.7,
                        Some(MasteryMark::Unknown),
                    ),
                ],
                None,
                None,
                true,
            ),
        ),
        (
            "reward-4-plain",
            reward(
                4,
                vec![
                    card("Lex Prime Barrel", Some(12), Some(45), 2, 0.97, None),
                    card("Kronen Prime Handle", Some(8), Some(15), 0, 0.95, None),
                    card("Forma Blueprint", None, None, 11, 0.99, None),
                    card(
                        "Mesa Prime Systems Blueprint",
                        Some(1234),
                        Some(65),
                        0,
                        0.55,
                        None,
                    ),
                ],
                None,
                None,
                true,
            ),
        ),
        (
            "reward-4-unverified",
            reward(
                4,
                vec![
                    card("Lex Prime Barrel", Some(12), Some(45), 0, 0.97, None),
                    card("Kronen Prime Handle", Some(8), Some(15), 0, 0.5, None),
                    card("Forma Blueprint", None, None, 0, 0.99, None),
                    card("Soma Prime Stock", Some(4), Some(25), 0, 0.9, None),
                ],
                None,
                None,
                false,
            ),
        ),
        ("reward-empty", reward(3, Vec::new(), None, None, true)),
    ]
}

pub fn reward_named(name: &str) -> RewardView {
    rewards()
        .into_iter()
        .find(|(n, _)| *n == name)
        .expect("reward scene")
        .1
}

fn cell(col: u8, row: u8, platinum: Option<u32>, mastery: Option<(u32, u32)>) -> KioskCell {
    KioskCell {
        col,
        row,
        name: format!("Item {col}-{row}"),
        platinum,
        mastery: mastery.map(|(held, uses)| KioskMastery { held, uses }),
    }
}

fn grid(rows: u8) -> Vec<KioskCell> {
    let mut cells = Vec::new();
    for row in 0..rows {
        for col in 0..6u8 {
            let p = 3 + u32::from(col) * 7 + u32::from(row) * 41 + u32::from(col * row) * 13;
            cells.push(cell(col, row, Some(p), None));
        }
    }
    cells
}

fn basket(rows: u8) -> Vec<BasketChip> {
    (0..rows)
        .map(|i| {
            let p = if i == 3 {
                None
            } else {
                Some(9 + u32::from(i) * 17)
            };
            BasketChip {
                index: i,
                name: format!("Basket {i}"),
                platinum: p,
            }
        })
        .collect()
}

fn kiosk(
    cells: Vec<KioskCell>,
    basket_rows: u8,
    mastery: KioskMasteryStatus,
    scroll_dy: f32,
) -> KioskView {
    let basket = basket(basket_rows);
    let total_platinum = basket.iter().map(|row| row.platinum).sum();
    KioskView {
        grid: None,
        session: 7,
        epoch: 3,
        cells,
        basket,
        total_platinum,
        scroll_dy,
        mastery,
    }
}

/// Kiosk scenes: `(name, view, frame)`.
pub fn kiosks() -> Vec<(&'static str, KioskView, KioskFrame)> {
    let mut with_strips = grid(3);
    for (col, row, held, uses) in [
        (1u8, 0u8, 0u32, 2u32),
        (3, 1, 1, 3),
        (5, 2, 12, 2),
        (0, 2, 0, 1),
    ] {
        if let Some(c) = with_strips
            .iter_mut()
            .find(|c| c.col == col && c.row == row)
        {
            c.mastery = Some(KioskMastery { held, uses });
        }
    }
    let grid_only = kiosk(grid(3), 0, KioskMasteryStatus::Off, 0.0);
    let full = kiosk(with_strips.clone(), 8, KioskMasteryStatus::Live, 0.0);
    let note = kiosk(with_strips, 3, KioskMasteryStatus::Unavailable, 0.0);
    let scrolled = kiosk(grid(4), 5, KioskMasteryStatus::Off, -93.5);
    let settled = |v: &KioskView| KioskFrame::settled(v);
    let faded = KioskFrame {
        scroll_dy: 0.0,
        opacity: 0.5,
    };
    vec![
        ("kiosk-grid", settled(&grid_only), grid_only),
        ("kiosk-full", settled(&full), full.clone()),
        ("kiosk-note", settled(&note), note),
        ("kiosk-scroll", settled(&scrolled), scrolled),
        ("kiosk-fade", faded, full),
    ]
    .into_iter()
    .map(|(n, f, v)| (n, v, f))
    .collect()
}

pub fn kiosk_named(name: &str) -> (KioskView, KioskFrame) {
    let (_, view, frame) = kiosks()
        .into_iter()
        .find(|(n, _, _)| *n == name)
        .expect("kiosk scene");
    (view, frame)
}
