use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub bg: D2D1_COLOR_F,
    pub sidebar_bg: D2D1_COLOR_F,
    pub header_bg: D2D1_COLOR_F,
    pub footer_bg: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_hover: D2D1_COLOR_F,
    pub card_pressed: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub card_border_hover: D2D1_COLOR_F,
    pub search_bg: D2D1_COLOR_F,
    pub search_border: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub nav_hover: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub edge_bg: D2D1_COLOR_F,
    pub edge_hover_bg: D2D1_COLOR_F,
    pub edge_border: D2D1_COLOR_F,
    pub scroll_track: D2D1_COLOR_F,
    pub scroll_thumb: D2D1_COLOR_F,
    pub danger_bg: D2D1_COLOR_F,
    pub dwm_border_colorref: u32,
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a,
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    rgba(r, g, b, 1.0)
}

pub const fn colorref(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn parse_hex_color(hex: &str, fallback: D2D1_COLOR_F) -> D2D1_COLOR_F {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return fallback;
    }
    let Ok(r) = u8::from_str_radix(&s[0..2], 16) else {
        return fallback;
    };
    let Ok(g) = u8::from_str_radix(&s[2..4], 16) else {
        return fallback;
    };
    let Ok(b) = u8::from_str_radix(&s[4..6], 16) else {
        return fallback;
    };
    rgb(r, g, b)
}

pub fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}

impl Theme {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "midnight" => Self {
                bg: rgb(12, 14, 22),
                sidebar_bg: rgb(16, 19, 30),
                header_bg: rgb(14, 17, 27),
                footer_bg: rgb(11, 13, 20),
                card_bg: rgb(22, 26, 40),
                card_hover: rgb(30, 36, 56),
                card_pressed: rgb(38, 46, 70),
                card_border: rgba(255, 255, 255, 0.06),
                card_border_hover: rgba(139, 120, 255, 0.55),
                search_bg: rgb(20, 24, 38),
                search_border: rgba(255, 255, 255, 0.12),
                divider: rgba(255, 255, 255, 0.07),
                text_primary: rgb(241, 244, 252),
                text_secondary: rgb(164, 174, 198),
                text_muted: rgb(108, 118, 142),
                nav_hover: rgba(255, 255, 255, 0.05),
                accent: rgb(124, 92, 255),
                edge_bg: rgb(18, 22, 35),
                edge_hover_bg: rgb(32, 38, 60),
                edge_border: rgba(124, 92, 255, 0.55),
                scroll_track: rgba(255, 255, 255, 0.03),
                scroll_thumb: rgba(255, 255, 255, 0.18),
                danger_bg: rgba(235, 87, 87, 0.16),
                dwm_border_colorref: colorref(46, 52, 78),
            },
            "slate" => Self {
                bg: rgb(24, 27, 32),
                sidebar_bg: rgb(30, 34, 40),
                header_bg: rgb(28, 31, 37),
                footer_bg: rgb(21, 24, 28),
                card_bg: rgb(36, 40, 48),
                card_hover: rgb(46, 51, 61),
                card_pressed: rgb(56, 62, 74),
                card_border: rgba(255, 255, 255, 0.07),
                card_border_hover: rgba(56, 189, 248, 0.55),
                search_bg: rgb(32, 36, 43),
                search_border: rgba(255, 255, 255, 0.13),
                divider: rgba(255, 255, 255, 0.08),
                text_primary: rgb(242, 245, 248),
                text_secondary: rgb(174, 182, 194),
                text_muted: rgb(120, 128, 140),
                nav_hover: rgba(255, 255, 255, 0.06),
                accent: rgb(56, 189, 248),
                edge_bg: rgb(30, 34, 40),
                edge_hover_bg: rgb(46, 51, 61),
                edge_border: rgba(56, 189, 248, 0.55),
                scroll_track: rgba(255, 255, 255, 0.04),
                scroll_thumb: rgba(255, 255, 255, 0.20),
                danger_bg: rgba(235, 87, 87, 0.16),
                dwm_border_colorref: colorref(60, 66, 78),
            },
            _ => Self {
                // Default Win11 Dark Fluent-inspired palette
                bg: rgb(22, 23, 28),
                sidebar_bg: rgb(27, 29, 36),
                header_bg: rgb(24, 26, 32),
                footer_bg: rgb(18, 19, 24),
                card_bg: rgb(33, 36, 44),
                card_hover: rgb(43, 47, 58),
                card_pressed: rgb(52, 57, 70),
                card_border: rgba(255, 255, 255, 0.065),
                card_border_hover: rgba(96, 165, 250, 0.60),
                search_bg: rgb(30, 32, 40),
                search_border: rgba(255, 255, 255, 0.12),
                divider: rgba(255, 255, 255, 0.075),
                text_primary: rgb(243, 245, 250),
                text_secondary: rgb(172, 179, 194),
                text_muted: rgb(118, 125, 140),
                nav_hover: rgba(255, 255, 255, 0.055),
                accent: rgb(96, 165, 250),
                edge_bg: rgb(28, 30, 38),
                edge_hover_bg: rgb(43, 48, 62),
                edge_border: rgba(96, 165, 250, 0.58),
                scroll_track: rgba(255, 255, 255, 0.03),
                scroll_thumb: rgba(255, 255, 255, 0.20),
                danger_bg: rgba(235, 87, 87, 0.16),
                dwm_border_colorref: colorref(56, 60, 74),
            },
        }
    }
}
