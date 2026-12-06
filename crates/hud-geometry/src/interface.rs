//! Warframe interface modes and their calibrated scale.

/// Legacy's scale times the window height: its menus keep a fixed pixel size, so its scale
/// against Full falls as the window grows. Measured on two own 2560x1440 captures (card pitch
/// 202.0 px against Full's 322.7), cross-checked against other measurements (pitch 201.7 px at
/// 1920x1080 and 202.2 px at 2560x1440, scale 0.31 at 2880p). Only 1440p is ours.
pub const LEGACY_SCALE_TIMES_HEIGHT: f32 = 901.0;

/// Legacy's reward block sits this many pixels left of the window's centre (measured at 1440p:
/// card centres at x=974, 1176, 1378 and 1580 on a 2560-wide frame).
pub const LEGACY_BLOCK_SHIFT_PX: f32 = -2.5;

/// The slider's range, in permille of Full.
const CUSTOM_MIN: u16 = 500;
const CUSTOM_MAX: u16 = 1000;

/// Which of the game's interface modes a frame is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Interface {
    /// The calibration: positions are fractions of the window height.
    #[default]
    Full,
    /// The fixed-pixel menu scale (`Flash.FlashDrawScaleMode = DSM_MATCH_SCREEN`).
    Legacy,
    /// The size slider, in permille of Full (`DSM_CUSTOM`). Build it with [`Interface::custom`].
    Custom(u16),
}

impl Interface {
    /// The slider at `scale` (0.5 to 1.0 of Full); `None` outside the slider. 1.0 is Full.
    pub fn custom(scale: f32) -> Option<Self> {
        if !scale.is_finite() {
            return None;
        }
        let permille = (scale * 1000.0).round();
        if !(f32::from(CUSTOM_MIN)..=f32::from(CUSTOM_MAX)).contains(&permille) {
            return None;
        }
        Some(if permille >= f32::from(CUSTOM_MAX) {
            Self::Full
        } else {
            Self::Custom(permille as u16)
        })
    }

    /// The factor the interface is drawn at against Full, on a window `height` pixels high.
    pub fn ui_scale(self, height: u32) -> f32 {
        match self {
            Self::Full => 1.0,
            Self::Legacy => LEGACY_SCALE_TIMES_HEIGHT / height.max(1) as f32,
            Self::Custom(permille) => f32::from(permille) / 1000.0,
        }
    }

    /// How far the reward block sits from the window's centre, in pixels, beyond what the scale
    /// explains.
    pub fn block_shift(self) -> f32 {
        match self {
            Self::Legacy => LEGACY_BLOCK_SHIFT_PX,
            Self::Full | Self::Custom(_) => 0.0,
        }
    }

    /// `full`, `legacy` or `custom`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Legacy => "legacy",
            Self::Custom(_) => "custom",
        }
    }

    /// The scale in percent on a window `height` pixels high, for a manifest or a label.
    pub fn percent(self, height: u32) -> u32 {
        (self.ui_scale(height) * 100.0).round() as u32
    }

    /// The mode `EE.cfg` records, or `None` when it says nothing (the keys are absent while the
    /// interface is Full, and a value out of range is not trusted).
    ///
    /// `Flash.FlashDrawScaleMode = DSM_MATCH_SCREEN` is Legacy; `DSM_CUSTOM` (or `MSM_CUSTOM`)
    /// with `Flash.FlashDrawScale = 0.75` is the slider at 75 %. The last occurrence of a key
    /// wins, spaces around `=` are accepted, and the scale only counts in Custom mode (the game
    /// ignores the stored value otherwise).
    pub fn from_ee_cfg(text: &str) -> Option<Self> {
        let mut mode = None;
        let mut scale = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "Flash.FlashDrawScaleMode" => mode = Some(value.trim()),
                "Flash.FlashDrawScale" => scale = value.trim().parse::<f32>().ok(),
                _ => {}
            }
        }
        match mode? {
            "DSM_MATCH_SCREEN" => Some(Self::Legacy),
            "DSM_CUSTOM" | "MSM_CUSTOM" => Self::custom(scale?),
            _ => None,
        }
    }
}
