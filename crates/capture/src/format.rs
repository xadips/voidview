//! Packed capture pixel layouts and RGBA8 conversion.
//! `wl_shm` reserves 0/1 for ARGB8888/XRGB8888; other codes are DRM fourccs.

const fn fourcc(code: &[u8; 4]) -> u32 {
    code[0] as u32 | (code[1] as u32) << 8 | (code[2] as u32) << 16 | (code[3] as u32) << 24
}

const WL_ARGB8888: u32 = 0;
const WL_XRGB8888: u32 = 1;
const ARGB8888: u32 = fourcc(b"AR24");
const XRGB8888: u32 = fourcc(b"XR24");
const ABGR8888: u32 = fourcc(b"AB24");
const XBGR8888: u32 = fourcc(b"XB24");
const RGBA8888: u32 = fourcc(b"RA24");
const RGBX8888: u32 = fourcc(b"RX24");
const BGRA8888: u32 = fourcc(b"BA24");
const BGRX8888: u32 = fourcc(b"BX24");
const ARGB2101010: u32 = fourcc(b"AR30");
const XRGB2101010: u32 = fourcc(b"XR30");
const ABGR2101010: u32 = fourcc(b"AB30");
const XBGR2101010: u32 = fourcc(b"XB30");
const RGBA1010102: u32 = fourcc(b"RA30");
const RGBX1010102: u32 = fourcc(b"RX30");
const BGRA1010102: u32 = fourcc(b"BA30");
const BGRX1010102: u32 = fourcc(b"BX30");

/// How the four bytes of one pixel hold its channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channels {
    /// Four 8-bit channels: the byte offset of R, G, B and of alpha (`None` for an X byte).
    Bytes {
        r: usize,
        g: usize,
        b: usize,
        a: Option<usize>,
    },
    /// One little-endian word of three 10-bit channels and 2 bits of alpha: each channel's shift.
    Packed10 {
        r: u32,
        g: u32,
        b: u32,
        a: Option<u32>,
    },
}

const fn bytes(r: usize, g: usize, b: usize, a: Option<usize>) -> Channels {
    Channels::Bytes { r, g, b, a }
}

const fn packed(r: u32, g: u32, b: u32, a: Option<u32>) -> Channels {
    Channels::Packed10 { r, g, b, a }
}

/// The buffer formats the capture backends can read, named by their DRM fourcc.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelLayout {
    Argb8888,
    Xrgb8888,
    Abgr8888,
    Xbgr8888,
    Rgba8888,
    Rgbx8888,
    Bgra8888,
    Bgrx8888,
    Argb2101010,
    Xrgb2101010,
    Abgr2101010,
    Xbgr2101010,
    Rgba1010102,
    Rgbx1010102,
    Bgra1010102,
    Bgrx1010102,
}

impl PixelLayout {
    pub const ALL: [Self; 16] = [
        Self::Argb8888,
        Self::Xrgb8888,
        Self::Abgr8888,
        Self::Xbgr8888,
        Self::Rgba8888,
        Self::Rgbx8888,
        Self::Bgra8888,
        Self::Bgrx8888,
        Self::Argb2101010,
        Self::Xrgb2101010,
        Self::Abgr2101010,
        Self::Xbgr2101010,
        Self::Rgba1010102,
        Self::Rgbx1010102,
        Self::Bgra1010102,
        Self::Bgrx1010102,
    ];

    /// A `wl_shm` format code: 0 is ARGB8888, 1 is XRGB8888, every other code is a DRM fourcc.
    pub const fn from_wl_shm(code: u32) -> Option<Self> {
        match code {
            WL_ARGB8888 => Some(Self::Argb8888),
            WL_XRGB8888 => Some(Self::Xrgb8888),
            other => Self::from_drm(other),
        }
    }

    /// A DRM fourcc, as in dmabuf format constraints.
    pub const fn from_drm(fourcc: u32) -> Option<Self> {
        Some(match fourcc {
            ARGB8888 => Self::Argb8888,
            XRGB8888 => Self::Xrgb8888,
            ABGR8888 => Self::Abgr8888,
            XBGR8888 => Self::Xbgr8888,
            RGBA8888 => Self::Rgba8888,
            RGBX8888 => Self::Rgbx8888,
            BGRA8888 => Self::Bgra8888,
            BGRX8888 => Self::Bgrx8888,
            ARGB2101010 => Self::Argb2101010,
            XRGB2101010 => Self::Xrgb2101010,
            ABGR2101010 => Self::Abgr2101010,
            XBGR2101010 => Self::Xbgr2101010,
            RGBA1010102 => Self::Rgba1010102,
            RGBX1010102 => Self::Rgbx1010102,
            BGRA1010102 => Self::Bgra1010102,
            BGRX1010102 => Self::Bgrx1010102,
            _ => return None,
        })
    }

    /// The DRM fourcc.
    pub const fn fourcc(self) -> u32 {
        match self {
            Self::Argb8888 => ARGB8888,
            Self::Xrgb8888 => XRGB8888,
            Self::Abgr8888 => ABGR8888,
            Self::Xbgr8888 => XBGR8888,
            Self::Rgba8888 => RGBA8888,
            Self::Rgbx8888 => RGBX8888,
            Self::Bgra8888 => BGRA8888,
            Self::Bgrx8888 => BGRX8888,
            Self::Argb2101010 => ARGB2101010,
            Self::Xrgb2101010 => XRGB2101010,
            Self::Abgr2101010 => ABGR2101010,
            Self::Xbgr2101010 => XBGR2101010,
            Self::Rgba1010102 => RGBA1010102,
            Self::Rgbx1010102 => RGBX1010102,
            Self::Bgra1010102 => BGRA1010102,
            Self::Bgrx1010102 => BGRX1010102,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Argb8888 => "ARGB8888",
            Self::Xrgb8888 => "XRGB8888",
            Self::Abgr8888 => "ABGR8888",
            Self::Xbgr8888 => "XBGR8888",
            Self::Rgba8888 => "RGBA8888",
            Self::Rgbx8888 => "RGBX8888",
            Self::Bgra8888 => "BGRA8888",
            Self::Bgrx8888 => "BGRX8888",
            Self::Argb2101010 => "ARGB2101010",
            Self::Xrgb2101010 => "XRGB2101010",
            Self::Abgr2101010 => "ABGR2101010",
            Self::Xbgr2101010 => "XBGR2101010",
            Self::Rgba1010102 => "RGBA1010102",
            Self::Rgbx1010102 => "RGBX1010102",
            Self::Bgra1010102 => "BGRA1010102",
            Self::Bgrx1010102 => "BGRX1010102",
        }
    }

    pub const fn is_10bit(self) -> bool {
        matches!(self.channels(), Channels::Packed10 { .. })
    }

    pub const fn has_alpha(self) -> bool {
        match self.channels() {
            Channels::Bytes { a, .. } => a.is_some(),
            Channels::Packed10 { a, .. } => a.is_some(),
        }
    }

    pub const fn bytes_per_pixel(self) -> usize {
        4
    }

    /// One pixel as RGBA8: 10-bit channels are scaled to 8 bits with rounding, 2-bit alpha is
    /// multiplied by 85, and an X byte gives alpha 255.
    pub fn decode(self, px: [u8; 4]) -> [u8; 4] {
        decode(self.channels(), &px)
    }

    /// Converts a row of packed pixels; `src` and `dst` hold the same number of pixels.
    pub(crate) fn decode_row(self, src: &[u8], dst: &mut [u8]) {
        let channels = self.channels();
        for (px, out) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0)
        {
            *out = decode(channels, px);
        }
    }

    const fn channels(self) -> Channels {
        match self {
            Self::Argb8888 => bytes(2, 1, 0, Some(3)),
            Self::Xrgb8888 => bytes(2, 1, 0, None),
            Self::Abgr8888 => bytes(0, 1, 2, Some(3)),
            Self::Xbgr8888 => bytes(0, 1, 2, None),
            Self::Rgba8888 => bytes(3, 2, 1, Some(0)),
            Self::Rgbx8888 => bytes(3, 2, 1, None),
            Self::Bgra8888 => bytes(1, 2, 3, Some(0)),
            Self::Bgrx8888 => bytes(1, 2, 3, None),
            Self::Argb2101010 => packed(20, 10, 0, Some(30)),
            Self::Xrgb2101010 => packed(20, 10, 0, None),
            Self::Abgr2101010 => packed(0, 10, 20, Some(30)),
            Self::Xbgr2101010 => packed(0, 10, 20, None),
            Self::Rgba1010102 => packed(22, 12, 2, Some(0)),
            Self::Rgbx1010102 => packed(22, 12, 2, None),
            Self::Bgra1010102 => packed(2, 12, 22, Some(0)),
            Self::Bgrx1010102 => packed(2, 12, 22, None),
        }
    }
}

fn scale10(v: u32) -> u8 {
    (((v & 0x3ff) * 255 + 511) / 1023) as u8
}

fn decode(channels: Channels, px: &[u8; 4]) -> [u8; 4] {
    match channels {
        Channels::Bytes { r, g, b, a } => [px[r], px[g], px[b], a.map_or(255, |a| px[a])],
        Channels::Packed10 { r, g, b, a } => {
            let w = u32::from_le_bytes(*px);
            [
                scale10(w >> r),
                scale10(w >> g),
                scale10(w >> b),
                a.map_or(255, |a| ((w >> a) & 0x3) as u8 * 85),
            ]
        }
    }
}

/// Encodes an RGBA8 pixel in `layout`, for building synthetic buffers.
#[cfg(test)]
pub(crate) fn encode(layout: PixelLayout, rgba: [u8; 4]) -> [u8; 4] {
    let to10 = |v: u8| (u32::from(v) * 1023 + 127) / 255;
    match layout.channels() {
        Channels::Bytes { r, g, b, a } => {
            let mut px = [0x5a; 4];
            px[r] = rgba[0];
            px[g] = rgba[1];
            px[b] = rgba[2];
            if let Some(a) = a {
                px[a] = rgba[3];
            }
            px
        }
        Channels::Packed10 { r, g, b, a } => {
            let mut w = to10(rgba[0]) << r | to10(rgba[1]) << g | to10(rgba[2]) << b;
            match a {
                Some(a) => w |= u32::from(rgba[3] / 85) << a,
                None => {
                    let x_bits = 0x3u32 << if r == 0 || b == 0 { 30 } else { 0 };
                    w |= x_bits;
                }
            }
            w.to_le_bytes()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PixelLayout::*;

    const ODD: [u8; 4] = [12, 200, 77, 255];

    #[test]
    fn fourcc_codes_match_drm() {
        assert_eq!(ARGB8888, 0x3432_5241);
        assert_eq!(XRGB8888, 0x3432_5258);
        assert_eq!(ABGR8888, 0x3432_4241);
        assert_eq!(XBGR8888, 0x3432_4258);
        assert_eq!(RGBA8888, 0x3432_4152);
        assert_eq!(BGRX8888, 0x3432_5842);
        assert_eq!(ARGB2101010, 0x3033_5241);
        assert_eq!(XRGB2101010, 0x3033_5258);
        assert_eq!(ABGR2101010, 0x3033_4241);
        assert_eq!(XBGR2101010, 0x3033_4258);
        assert_eq!(RGBA1010102, 0x3033_4152);
        assert_eq!(BGRX1010102, 0x3033_5842);
    }

    #[test]
    fn wl_shm_and_drm_spellings_agree() {
        assert_eq!(PixelLayout::from_wl_shm(0), Some(Argb8888));
        assert_eq!(PixelLayout::from_wl_shm(1), Some(Xrgb8888));
        assert_eq!(PixelLayout::from_wl_shm(ARGB8888), Some(Argb8888));
        assert_eq!(PixelLayout::from_wl_shm(XRGB8888), Some(Xrgb8888));
        assert_eq!(PixelLayout::from_drm(0), None);
        assert_eq!(PixelLayout::from_drm(1), None);
        assert_eq!(PixelLayout::from_wl_shm(fourcc(b"NV12")), None);
        assert_eq!(PixelLayout::from_wl_shm(XBGR2101010), Some(Xbgr2101010));
        for layout in PixelLayout::ALL {
            assert_eq!(PixelLayout::from_drm(layout.fourcc()), Some(layout));
            assert_eq!(PixelLayout::from_wl_shm(layout.fourcc()), Some(layout));
            assert_eq!(layout.bytes_per_pixel(), 4);
        }
    }

    #[test]
    fn names_flags_and_table_agree() {
        assert_eq!(Xbgr2101010.name(), "XBGR2101010");
        assert!(Xbgr2101010.is_10bit() && !Xbgr2101010.has_alpha());
        assert!(Argb8888.has_alpha() && !Argb8888.is_10bit());
        assert!(Rgba1010102.has_alpha() && Rgba1010102.is_10bit());
        assert!(!Bgrx8888.has_alpha());
        for layout in PixelLayout::ALL {
            let name = layout.name();
            assert_eq!(
                layout.is_10bit(),
                name.ends_with("2101010") || name.ends_with("1010102")
            );
            assert_eq!(layout.has_alpha(), name.contains('A'));
        }
    }

    #[test]
    fn every_8888_variant_reads_channels_in_order() {
        let px = [0x10, 0x20, 0x30, 0x40];
        let cases = [
            (Argb8888, [0x30, 0x20, 0x10, 0x40]),
            (Xrgb8888, [0x30, 0x20, 0x10, 0xff]),
            (Abgr8888, [0x10, 0x20, 0x30, 0x40]),
            (Xbgr8888, [0x10, 0x20, 0x30, 0xff]),
            (Rgba8888, [0x40, 0x30, 0x20, 0x10]),
            (Rgbx8888, [0x40, 0x30, 0x20, 0xff]),
            (Bgra8888, [0x20, 0x30, 0x40, 0x10]),
            (Bgrx8888, [0x20, 0x30, 0x40, 0xff]),
        ];
        for (layout, want) in cases {
            assert_eq!(layout.decode(px), want, "{}", layout.name());
        }
    }

    #[test]
    fn every_2101010_variant_reads_channels_in_order() {
        // R = 1023 at shift `r`, G = 512 at shift `g`, B = 0, plus raw alpha (or X) bits.
        let word = |r: u32, g: u32, alpha_bits: u32| -> [u8; 4] {
            (1023 << r | 512 << g | alpha_bits).to_le_bytes()
        };
        let cases = [
            (Argb2101010, word(20, 10, 0b10 << 30), [255, 128, 0, 170]),
            (Xrgb2101010, word(20, 10, 0b11 << 30), [255, 128, 0, 255]),
            (Abgr2101010, word(0, 10, 0b10 << 30), [255, 128, 0, 170]),
            (Xbgr2101010, word(0, 10, 0b01 << 30), [255, 128, 0, 255]),
            (Rgba1010102, word(22, 12, 0b10), [255, 128, 0, 170]),
            (Rgbx1010102, word(22, 12, 0b11), [255, 128, 0, 255]),
            (Bgra1010102, word(2, 12, 0b10), [255, 128, 0, 170]),
            (Bgrx1010102, word(2, 12, 0b01), [255, 128, 0, 255]),
        ];
        for (layout, bytes, want) in cases {
            assert!(layout.is_10bit());
            assert_eq!(layout.decode(bytes), want, "{}", layout.name());
        }
    }

    #[test]
    fn ten_bit_scaling_rounds_to_nearest() {
        assert_eq!(scale10(0), 0);
        assert_eq!(scale10(1023), 255);
        assert_eq!(scale10(2), 0);
        assert_eq!(scale10(3), 1);
        assert_eq!(scale10(511), 127);
        assert_eq!(scale10(513), 128);
    }

    #[test]
    fn encode_then_decode_round_trips_every_layout() {
        for layout in PixelLayout::ALL {
            let got = layout.decode(encode(layout, ODD));
            for c in 0..3 {
                assert!(
                    got[c].abs_diff(ODD[c]) <= 1,
                    "{} channel {c}: {got:?}",
                    layout.name()
                );
            }
        }
    }

    #[test]
    fn decode_row_matches_per_pixel_decode() {
        let src: Vec<u8> = (0u8..32).collect();
        for layout in [Xrgb8888, Rgba8888, Xbgr2101010, Argb2101010] {
            let mut dst = vec![0; 32];
            layout.decode_row(&src, &mut dst);
            for (px, out) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks::<4>().0) {
                assert_eq!(layout.decode(*px), *out);
            }
        }
    }
}
