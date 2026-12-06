//! The kiosk slice's lines for `watch`.

use runtime::KioskSlice;
use runtime::kiosk_poller::KioskState;

fn state_word(state: KioskState) -> &'static str {
    match state {
        KioskState::Closed => "closed",
        KioskState::Open => "open",
        KioskState::Closing => "closing",
    }
}

/// What `watch` prints when the kiosk slice changed.
pub fn lines(slice: &KioskSlice) -> Vec<String> {
    let Some(session) = slice.session else {
        return vec!["kiosk: closed".to_owned()];
    };
    let scroll = match slice.scroll.dy {
        Some(dy) => format!("scroll {dy:+}"),
        None => "scroll unreadable".to_owned(),
    };
    vec![format!(
        "kiosk: {} (visit {session}), {} grid chip(s), {} basket row(s), {scroll}",
        state_word(slice.state),
        slice.cells.len(),
        slice.basket.len()
    )]
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use runtime::kiosk_poller::{ChipRect, KioskBasketRow, KioskCell, KioskScroll};

    use super::*;

    fn rect() -> ChipRect {
        ChipRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    }

    fn slice(
        session: Option<u64>,
        state: KioskState,
        names: &[&str],
        dy: Option<i32>,
    ) -> KioskSlice {
        KioskSlice {
            session,
            state,
            cells: names
                .iter()
                .enumerate()
                .map(|(col, name)| KioskCell {
                    col: col as u32,
                    row: 0,
                    name: (*name).into(),
                    score: 1.0,
                    rect: rect(),
                })
                .collect(),
            basket: if names.is_empty() {
                Vec::new()
            } else {
                vec![KioskBasketRow {
                    index: 0,
                    name: "Ash Prime Systems".into(),
                    quantity: 2,
                    score: 1.0,
                    rect: rect(),
                }]
            },
            scroll: KioskScroll { look: 1, dy },
            read_latency: (!names.is_empty()).then(|| Duration::from_millis(120)),
            engine: Some("ppocr/rten".into()),
            interface: Some("full".into()),
            ..KioskSlice::default()
        }
    }

    #[test]
    fn a_changed_slice_prints_one_line() {
        assert_eq!(lines(&KioskSlice::default()), ["kiosk: closed"]);
        assert_eq!(
            lines(&slice(
                Some(3),
                KioskState::Open,
                &["Ash Prime Systems"],
                Some(-4)
            )),
            ["kiosk: open (visit 3), 1 grid chip(s), 1 basket row(s), scroll -4"]
        );
        assert_eq!(
            lines(&slice(Some(3), KioskState::Closing, &[], None))[0],
            "kiosk: closing (visit 3), 0 grid chip(s), 0 basket row(s), scroll unreadable"
        );
    }
}
