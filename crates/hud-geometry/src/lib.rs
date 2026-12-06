//! Pure calibrated HUD geometry and shared pixel rectangles.
#![forbid(unsafe_code)]

pub mod interface;
pub mod kiosk;
mod rect;
pub mod reward;

pub use interface::Interface;
pub use rect::{BufferSize, MAX_DIMENSION, Rect, scale_2560, scaled_rect_2560};
