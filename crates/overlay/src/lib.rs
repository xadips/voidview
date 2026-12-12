//! Layout maps Warframe's 1920x1080 HUD design coordinates into top-left-origin surface-buffer pixels.
//! Nested [`DrawOp`] layers clip and composite as a group. [`render::Renderer`] paints the list,
//! and platform surfaces present on frame-ready events. [`placement`] maps global geometry and
//! capture buffers into this coordinate space.

pub mod anim;
pub mod damage;
pub mod draw;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod fonts;
pub mod icon;
pub mod layout;
pub mod message;
pub mod placement;
pub mod render;
pub mod scene;
pub mod surface;
pub mod text;
pub mod units;
pub mod view;

pub use anim::{Fade, KioskMotion, Presence, ScrollChase};
pub use draw::{Damage, DrawList, DrawListError, DrawOp, Icon, Stroke};
#[cfg(any(test, feature = "test-support"))]
pub use fake::FakeSurface;
pub use fonts::CosmicText;
pub use layout::{
    CALIBRATION_CENTRE_X, CALIBRATION_HEIGHT, DesignPoint, DesignX, HAlign, HudFrame, VAlign,
    anchor_rect, snap_rect,
};
pub use message::{
    ContentKind, Disconnected, HideReason, OverlayCommand, OverlayContent, OverlayEvent,
    OverlayReceiver, OverlaySender, Wake, WakeSignal, channel,
};
pub use placement::{Placement, PlacementError, surface_buffer_size};
pub use render::{CopyError, PixelOrder, RenderError, Renderer};
pub use scene::kiosk::{KioskFrame, kiosk_scene};
pub use scene::relic_picker::{RelicPickerRow, RelicPickerView, relic_picker_scene};
pub use scene::reward::{reward_scene, strip_rect};
pub use scene::riven::{RivenPreview, riven_preview_scene, riven_scene};
pub use surface::{
    OverlaySurface, SurfaceConfig, SurfaceError, SurfaceEvent, SurfaceKind, SurfaceTarget,
};
pub use text::{
    FixedMeasure, FontRole, TextMeasure, TextMetrics, TextRun, TextStyle, Weight, place_text,
    wrap_words,
};
pub use units::{PxPoint, PxRect, PxSize, Rgba8};
pub use view::{
    BasketChip, KIOSK_COLUMNS, KIOSK_ROWS, KioskCell, KioskMastery, KioskMasteryStatus, KioskView,
    MasteryMark, RewardCardView, RewardView, RivenStatView, RivenView, SetPart, UNCERTAIN_BELOW,
    ViewError,
};
