//! Warm stone (Light) and deep warm charcoal (Dark) theme palettes for Hashi.

use rune::tok::{Family, TextStyle};
use rune::Color;

#[derive(Clone, Copy, Debug)]
pub struct HashiTheme {
    pub dark: bool,
    pub hair: f32,

    // Surfaces
    pub canvas: Color,
    pub surface: Color,
    pub subtle: Color,
    pub hover: Color,
    pub press: Color,
    pub border: Color,
    pub divider: Color,

    // Text
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,

    // Brand / Accent (vermilion)
    pub accent: Color,
    pub accent_soft: Color,
    pub accent_text: Color,

    // Primary CTA button ("Verbinden")
    pub cta_bg: Color,
    pub cta_fg: Color,
    pub cta_hover: Color,

    // Bottom status bar
    pub status_bg: Color,
    pub status_fg: Color,
    pub status_muted: Color,

    // Semantic status colors
    pub green: Color,
    pub green_badge_bg: Color,
    pub green_badge_fg: Color,
    pub amber: Color,
    pub idle_gray: Color,
    pub error: Color,

    // Transfer progress bars
    pub progress_track: Color,
    pub progress_upload: Color,
    pub progress_download: Color,

    // Elevation
    pub shadow: Color,
    pub shadow_soft: Color,
    pub overlay_scrim: Color,
}

fn hex(rgb: u32) -> Color {
    Color::srgb(rgb)
}

impl HashiTheme {
    pub fn for_dark(dark: bool, scale: f32) -> Self {
        let hair = (1.0 / scale.max(1.0)).max(0.5);
        if dark {
            Self::dark(hair)
        } else {
            Self::light(hair)
        }
    }

    pub fn light(hair: f32) -> Self {
        Self {
            dark: false,
            hair,

            canvas: hex(0xF3F1EB),
            surface: hex(0xFFFFFF),
            subtle: hex(0xF8F6F1),
            hover: hex(0xEFECE4),
            press: hex(0xE6E2D8),
            border: hex(0xE6E2D8),
            divider: hex(0xEDEAE1),

            text_primary: hex(0x1C1B19),
            text_secondary: hex(0x7A766E),
            text_muted: hex(0xA5A096),

            accent: hex(0xB8432E),
            accent_soft: hex(0xF9EBE8),
            accent_text: hex(0xB8432E),

            cta_bg: hex(0x1C1B19),
            cta_fg: hex(0xFFFFFF),
            cta_hover: hex(0x2F2D29),

            status_bg: hex(0x1C1B19),
            status_fg: hex(0xE5E2DA),
            status_muted: hex(0xA5A096),

            green: hex(0x3D8B5E),
            green_badge_bg: hex(0xE7F4EC),
            green_badge_fg: hex(0x2F704A),
            amber: hex(0xD4A024),
            idle_gray: hex(0xA8A39A),
            error: hex(0xB8432E),

            progress_track: hex(0xEAE7DF),
            progress_upload: hex(0xB8432E),
            progress_download: hex(0x1C1B19),

            shadow: Color::BLACK.alpha(0.06),
            shadow_soft: Color::BLACK.alpha(0.03),
            overlay_scrim: Color::BLACK.alpha(0.28),
        }
    }

    pub fn dark(hair: f32) -> Self {
        Self {
            dark: true,
            hair,

            canvas: hex(0x161513),
            surface: hex(0x1E1D1A),
            subtle: hex(0x252420),
            hover: hex(0x2A2824),
            press: hex(0x33312C),
            border: hex(0x2D2B27),
            divider: hex(0x262420),

            text_primary: hex(0xEAE6DF),
            text_secondary: hex(0x8E8A80),
            text_muted: hex(0x635F58),

            accent: hex(0xD95A42),
            accent_soft: hex(0x36221E),
            accent_text: hex(0xE46C55),

            cta_bg: hex(0xEAE6DF),
            cta_fg: hex(0x161513),
            cta_hover: hex(0xFFFFFF),

            status_bg: hex(0x11100E),
            status_fg: hex(0xD5D1C8),
            status_muted: hex(0x8A857C),

            green: hex(0x46A36D),
            green_badge_bg: hex(0x1D3326),
            green_badge_fg: hex(0x5BBD84),
            amber: hex(0xE0B038),
            idle_gray: hex(0x5E5B55),
            error: hex(0xE06149),

            progress_track: hex(0x2E2C28),
            progress_upload: hex(0xD95A42),
            progress_download: hex(0xEAE6DF),

            shadow: Color::BLACK.alpha(0.28),
            shadow_soft: Color::BLACK.alpha(0.16),
            overlay_scrim: Color::BLACK.alpha(0.55),
        }
    }
}

/// Typography presets for Hashi.
#[allow(dead_code)]
pub mod typo {
    use super::*;

    pub const BRAND_KANJI: TextStyle = TextStyle::new(17.0, 600.0).lh(20.0);
    pub const BRAND_TITLE: TextStyle =
        TextStyle::new(17.0, 700.0).family(Family::Named("Georgia, \"Noto Serif\", serif")).lh(20.0);
    pub const BRAND_SUB: TextStyle = TextStyle::new(10.0, 400.0).lh(12.0).tracking(0.15);

    pub const PANE_KANJI: TextStyle = TextStyle::new(14.0, 600.0).lh(18.0);
    pub const PANE_TITLE: TextStyle = TextStyle::new(13.5, 600.0).lh(18.0);

    pub const SECTION_HDR: TextStyle = TextStyle::new(10.0, 600.0).lh(13.0).tracking(0.6);
    pub const TABLE_HDR: TextStyle = TextStyle::new(10.0, 600.0).lh(14.0).tracking(0.5);

    pub const BODY: TextStyle = TextStyle::new(12.5, 400.0).lh(16.0);
    pub const BODY_MEDIUM: TextStyle = TextStyle::new(12.5, 500.0).lh(16.0);
    pub const BODY_SEMI: TextStyle = TextStyle::new(12.5, 600.0).lh(16.0);
    pub const BODY_SM: TextStyle = TextStyle::new(11.5, 400.0).lh(15.0);
    pub const BODY_SM_MEDIUM: TextStyle = TextStyle::new(11.5, 500.0).lh(15.0);

    pub const LABEL: TextStyle = TextStyle::new(12.0, 500.0).lh(15.0);
    pub const LABEL_SEMI: TextStyle = TextStyle::new(12.0, 600.0).lh(15.0);
    pub const CAPTION: TextStyle = TextStyle::new(11.0, 400.0).lh(14.0);
    pub const BADGE: TextStyle = TextStyle::new(10.5, 500.0).lh(13.0);

    pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).mono().lh(16.0);
    pub const MONO_SM: TextStyle = TextStyle::new(11.0, 400.0).mono().lh(14.0);
    pub const MONO_XS: TextStyle = TextStyle::new(10.5, 400.0).mono().lh(14.0);
    pub const MONO_NUM: TextStyle =
        TextStyle::new(12.0, 400.0).mono().lh(16.0).features("'tnum' 1");
    pub const MONO_NUM_SM: TextStyle =
        TextStyle::new(11.0, 400.0).mono().lh(14.0).features("'tnum' 1");

    pub const DIALOG_TITLE: TextStyle = TextStyle::new(15.0, 600.0).lh(20.0);
    pub const STATUS: TextStyle = TextStyle::new(11.5, 400.0).lh(14.0);
    pub const STATUS_MONO: TextStyle =
        TextStyle::new(11.0, 400.0).mono().lh(14.0).features("'tnum' 1");
}
