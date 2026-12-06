//! Ducat Kiosk grid and basket recognition. Geometry is engine-free for overlay reuse; the caller
//! owns OCR engines, selects the interface layout, and may cache or parallelize each look.

pub mod geometry;
pub mod look;
pub mod matching;
pub mod ocr;
pub mod prep;
pub mod scroll;
pub mod view;

#[cfg(test)]
mod testing;

pub use look::{Look, PersistentLook, look, look_cached, look_in, look_parallel};
pub use ocr::{
    BasketRow, GridCell, MATCH_FLOOR, QuantityPrep, ReadOptions, SlotCache, read_basket_in,
    read_grid_in,
};
pub use scroll::{
    LocatedLabels, estimate_dy, label_offset_with, row_profiles, row_profiles_for, to_design_px_in,
};
pub use view::{
    BasketChip, CellChip, KioskMastery, KioskView, MasteryStatus, build_view, mask_published_chips,
};
