use crate::catalog::make_badge;
use crate::config::{EdgePosition, ItemConfig, ItemKind};
use crate::icons::IconCache;
use crate::theme::{parse_hex_color, rgb, rgba, with_alpha, Theme};
use crate::ui::{AppState, FooterButton, HeaderButton, HitTarget, RectF, FOOTER_H, HEADER_H, SIDEBAR_W};
use crate::usage::{fmt_age, fmt_tokens, island_pills, match_account_for_item, AccountUsage, BarKind, UsageSnapshot};
use std::mem::size_of;
use windows::core::{w, HSTRING, Interface};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub struct Renderer {
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    island_rt: Option<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)>,
    fmt_brand: IDWriteTextFormat,
    fmt_nav: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_card_title: IDWriteTextFormat,
    fmt_card_sub: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_pill: IDWriteTextFormat,
    fmt_search: IDWriteTextFormat,
    fmt_footer: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    fmt_empty: IDWriteTextFormat,
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    mem_w: i32,
    mem_h: i32,
    island_dc: HDC,
    island_bmp: HBITMAP,
    island_w: i32,
    island_h: i32,
    pub icons: IconCache,
}

impl Renderer {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = d2d_factory
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);

            let brush = rt
                .CreateSolidColorBrush(&rgb(255, 255, 255), None)
                .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))?;

            let mk_fmt = |size: f32,
                          weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
                          align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT|
             -> Result<IDWriteTextFormat, String> {
                let f = dwrite_factory
                    .CreateTextFormat(
                        w!("Segoe UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("en-us"),
                    )
                    .map_err(|e| format!("CreateTextFormat failed: {e}"))?;
                f.SetTextAlignment(align).ok();
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok();
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok();
                f.SetReadingDirection(DWRITE_READING_DIRECTION_LEFT_TO_RIGHT)
                    .ok();
                Ok(f)
            };

            let fmt_brand = mk_fmt(15.0, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_nav = mk_fmt(13.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_section =
                mk_fmt(11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_card_title =
                mk_fmt(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_card_sub =
                mk_fmt(11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_badge = mk_fmt(12.5, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let fmt_pill = mk_fmt(9.5, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let fmt_search =
                mk_fmt(13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_footer =
                mk_fmt(11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let fmt_btn = mk_fmt(11.5, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let fmt_empty =
                mk_fmt(13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER)?;

            let mem_dc = CreateCompatibleDC(None);
            Ok(Self {
                d2d_factory,
                _dwrite_factory: dwrite_factory,
                rt,
                brush,
                island_rt: None,
                fmt_brand,
                fmt_nav,
                fmt_section,
                fmt_card_title,
                fmt_card_sub,
                fmt_badge,
                fmt_pill,
                fmt_search,
                fmt_footer,
                fmt_btn,
                fmt_empty,
                mem_dc,
                mem_bmp: HBITMAP::default(),
                mem_w: 0,
                mem_h: 0,
                island_dc: HDC::default(),
                island_bmp: HBITMAP::default(),
                island_w: 0,
                island_h: 0,
                icons: IconCache::default(),
            })
        }
    }

    pub fn release_surface(&mut self) {
        self.icons.clear();
        unsafe {
            if !self.mem_bmp.is_invalid() {
                let _ = DeleteObject(self.mem_bmp);
                self.mem_bmp = HBITMAP::default();
                self.mem_w = 0;
                self.mem_h = 0;
            }
        }
    }

    fn ensure_surface(&mut self, px_w: i32, px_h: i32) -> bool {
        if px_w <= 0 || px_h <= 0 {
            return false;
        }
        if self.mem_w == px_w && self.mem_h == px_h && !self.mem_bmp.is_invalid() {
            return true;
        }
        unsafe {
            if !self.mem_bmp.is_invalid() {
                let _ = DeleteObject(self.mem_bmp);
                self.mem_bmp = HBITMAP::default();
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: px_w,
                    biHeight: -px_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(self.mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            if let Ok(hbm) = bmp {
                if !hbm.is_invalid() {
                    SelectObject(self.mem_dc, hbm);
                    self.mem_bmp = hbm;
                    self.mem_w = px_w;
                    self.mem_h = px_h;
                    return true;
                }
            }
        }
        false
    }

    fn set_color(&self, c: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&c);
        }
    }

    fn fill_rect(&self, r: RectF, c: D2D1_COLOR_F) {
        self.set_color(c);
        unsafe {
            self.rt.FillRectangle(
                &D2D_RECT_F {
                    left: r.x,
                    top: r.y,
                    right: r.right(),
                    bottom: r.bottom(),
                },
                &self.brush,
            );
        }
    }

    fn fill_round(&self, r: RectF, rad: f32, c: D2D1_COLOR_F) {
        self.set_color(c);
        unsafe {
            self.rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    radiusX: rad,
                    radiusY: rad,
                },
                &self.brush,
            );
        }
    }

    fn stroke_round(&self, r: RectF, rad: f32, c: D2D1_COLOR_F, width: f32) {
        self.set_color(c);
        unsafe {
            self.rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    radiusX: rad,
                    radiusY: rad,
                },
                &self.brush,
                width,
                None,
            );
        }
    }

    fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: D2D1_COLOR_F, width: f32) {
        self.set_color(c);
        unsafe {
            self.rt.DrawLine(
                D2D_POINT_2F { x: x1, y: y1 },
                D2D_POINT_2F { x: x2, y: y2 },
                &self.brush,
                width,
                None,
            );
        }
    }

    fn draw_text(&self, text: &str, fmt: &IDWriteTextFormat, r: RectF, c: D2D1_COLOR_F) {
        if text.is_empty() {
            return;
        }
        let hs = HSTRING::from(text);
        let wide = hs.as_wide();
        self.set_color(c);
        unsafe {
            self.rt.DrawText(
                wide,
                fmt,
                &D2D_RECT_F {
                    left: r.x,
                    top: r.y,
                    right: r.right(),
                    bottom: r.bottom(),
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn draw_nav_icon(&self, icon: &str, cx: f32, cy: f32, c: D2D1_COLOR_F) {
        match icon {
            "star" => {
                self.draw_line(cx, cy - 5.5, cx + 1.8, cy - 1.5, c, 1.5);
                self.draw_line(cx + 1.8, cy - 1.5, cx + 6.0, cy - 1.0, c, 1.5);
                self.draw_line(cx + 6.0, cy - 1.0, cx + 2.8, cy + 2.0, c, 1.5);
                self.draw_line(cx + 2.8, cy + 2.0, cx + 3.8, cy + 6.0, c, 1.5);
                self.draw_line(cx + 3.8, cy + 6.0, cx, cy + 3.8, c, 1.5);
                self.draw_line(cx, cy + 3.8, cx - 3.8, cy + 6.0, c, 1.5);
                self.draw_line(cx - 3.8, cy + 6.0, cx - 2.8, cy + 2.0, c, 1.5);
                self.draw_line(cx - 2.8, cy + 2.0, cx - 6.0, cy - 1.0, c, 1.5);
                self.draw_line(cx - 6.0, cy - 1.0, cx - 1.8, cy - 1.5, c, 1.5);
                self.draw_line(cx - 1.8, cy - 1.5, cx, cy - 5.5, c, 1.5);
            }
            "spark" => {
                // Crisp 4-point spark diamond + corner glint
                self.draw_line(cx, cy - 6.5, cx + 2.0, cy - 2.0, c, 1.6);
                self.draw_line(cx + 2.0, cy - 2.0, cx + 6.5, cy, c, 1.6);
                self.draw_line(cx + 6.5, cy, cx + 2.0, cy + 2.0, c, 1.6);
                self.draw_line(cx + 2.0, cy + 2.0, cx, cy + 6.5, c, 1.6);
                self.draw_line(cx, cy + 6.5, cx - 2.0, cy + 2.0, c, 1.6);
                self.draw_line(cx - 2.0, cy + 2.0, cx - 6.5, cy, c, 1.6);
                self.draw_line(cx - 6.5, cy, cx - 2.0, cy - 2.0, c, 1.6);
                self.draw_line(cx - 2.0, cy - 2.0, cx, cy - 6.5, c, 1.6);
                self.fill_round(RectF::new(cx + 4.0, cy - 6.5, 2.5, 2.5), 1.0, c);
            }
            "gauge" => {
                // Crisp speedometer gauge icon
                self.stroke_round(RectF::new(cx - 5.8, cy - 5.4, 11.6, 11.6), 5.8, c, 1.45);
                self.draw_line(cx, cy + 0.6, cx + 3.2, cy - 2.8, c, 1.5);
                self.fill_round(RectF::new(cx - 1.3, cy - 0.7, 2.6, 2.6), 1.3, c);
                self.draw_line(cx - 3.6, cy + 4.0, cx + 3.6, cy + 4.0, c, 1.25);
            }
            "code" => {
                self.draw_line(cx - 6.0, cy, cx - 2.8, cy - 3.6, c, 1.6);
                self.draw_line(cx - 6.0, cy, cx - 2.8, cy + 3.6, c, 1.6);
                self.draw_line(cx + 6.0, cy, cx + 2.8, cy - 3.6, c, 1.6);
                self.draw_line(cx + 6.0, cy, cx + 2.8, cy + 3.6, c, 1.6);
                self.draw_line(cx - 1.2, cy + 4.5, cx + 1.2, cy - 4.5, c, 1.5);
            }
            "sigma" => {
                self.draw_line(cx + 4.5, cy - 5.0, cx - 4.5, cy - 5.0, c, 1.6);
                self.draw_line(cx - 4.5, cy - 5.0, cx + 1.0, cy, c, 1.6);
                self.draw_line(cx + 1.0, cy, cx - 4.5, cy + 5.0, c, 1.6);
                self.draw_line(cx - 4.5, cy + 5.0, cx + 4.5, cy + 5.0, c, 1.6);
            }
            "doc" => {
                self.stroke_round(RectF::new(cx - 4.8, cy - 5.8, 9.6, 11.6), 1.6, c, 1.4);
                self.draw_line(cx - 2.5, cy - 2.0, cx + 2.5, cy - 2.0, c, 1.2);
                self.draw_line(cx - 2.5, cy + 0.8, cx + 2.5, cy + 0.8, c, 1.2);
                self.draw_line(cx - 2.5, cy + 3.4, cx + 0.8, cy + 3.4, c, 1.2);
            }
            "globe" => {
                self.stroke_round(RectF::new(cx - 5.5, cy - 5.5, 11.0, 11.0), 5.5, c, 1.4);
                self.stroke_round(RectF::new(cx - 2.6, cy - 5.5, 5.2, 11.0), 2.6, c, 1.2);
                self.draw_line(cx - 5.2, cy, cx + 5.2, cy, c, 1.2);
            }
            "gear" => {
                self.stroke_round(RectF::new(cx - 4.8, cy - 4.8, 9.6, 9.6), 4.8, c, 1.8);
                self.stroke_round(RectF::new(cx - 1.8, cy - 1.8, 3.6, 3.6), 1.8, c, 1.2);
                self.draw_line(cx, cy - 6.6, cx, cy - 4.6, c, 1.6);
                self.draw_line(cx, cy + 4.6, cx, cy + 6.6, c, 1.6);
                self.draw_line(cx - 6.6, cy, cx - 4.6, cy, c, 1.6);
                self.draw_line(cx + 4.6, cy, cx + 6.6, cy, c, 1.6);
            }
            _ => {
                // Crisp 2x2 grid
                self.fill_round(RectF::new(cx - 5.2, cy - 5.2, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx + 1.0, cy - 5.2, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx - 5.2, cy + 1.0, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx + 1.0, cy + 1.0, 4.2, 4.2), 1.0, c);
            }
        }
    }

    fn draw_card(&mut self, state: &AppState, theme: &Theme, item: &ItemConfig, rect: RectF, idx: usize, missing: bool, page_accent: D2D1_COLOR_F) {
        let is_hover = state.hover == HitTarget::Card(idx);
        let is_pressed = state.pressed == HitTarget::Card(idx);
        let is_selected = state.selected_card == Some(idx);

        let accent = if !item.accent.trim().is_empty() {
            parse_hex_color(&item.accent, page_accent)
        } else {
            page_accent
        };

        let bg = if is_pressed {
            theme.card_pressed
        } else if is_hover || is_selected {
            theme.card_hover
        } else {
            theme.card_bg
        };
        let border = if is_hover || is_selected {
            with_alpha(accent, 0.72)
        } else {
            theme.card_border
        };

        self.fill_round(rect, 9.0, bg);
        self.stroke_round(rect, 9.0, border, if is_selected || is_hover { 1.3 } else { 1.0 });

        // Icon box on the left
        let icon_box = RectF::new(rect.x + 11.0, rect.y + (rect.h - 36.0) * 0.5, 36.0, 36.0);
        let loaded_bmp = self
            .rt
            .cast::<windows::Win32::Graphics::Direct2D::ID2D1RenderTarget>()
            .ok()
            .and_then(|base_rt| self.icons.get_or_load(&base_rt, item));
        if let Some(bmp) = loaded_bmp {
            self.fill_round(icon_box, 8.0, with_alpha(rgb(255, 255, 255), 0.04));
            let dest = D2D_RECT_F {
                left: icon_box.x + 4.0,
                top: icon_box.y + 4.0,
                right: icon_box.right() - 4.0,
                bottom: icon_box.bottom() - 4.0,
            };
            unsafe {
                self.rt.DrawBitmap(
                    &bmp,
                    Some(&dest),
                    if missing { 0.45 } else { 1.0 },
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        } else {
            let badge_bg = if missing {
                with_alpha(theme.text_muted, 0.22)
            } else {
                with_alpha(accent, 0.24)
            };
            self.fill_round(icon_box, 8.0, badge_bg);
            self.stroke_round(icon_box, 8.0, with_alpha(accent, if missing { 0.2 } else { 0.55 }), 1.0);
            let badge_text = if !item.badge.trim().is_empty() {
                item.badge.trim().chars().take(2).collect::<String>()
            } else {
                make_badge(&item.name)
            };
            let text_col = if missing {
                theme.text_muted
            } else {
                theme.text_primary
            };
            self.draw_text(&badge_text, &self.fmt_badge, icon_box, text_col);
        }

        // Kind pill badge (top-right) for CLI / UWP / URL
        let pill_info = match item.kind {
            ItemKind::Cli => Some(("CLI", with_alpha(accent, 0.26), theme.text_primary)),
            ItemKind::Uwp => Some(("APP", with_alpha(rgb(56, 189, 248), 0.18), theme.text_secondary)),
            ItemKind::Url => Some(("WEB", with_alpha(rgb(52, 211, 153), 0.18), theme.text_secondary)),
            ItemKind::System => Some(("SYS", with_alpha(rgb(251, 191, 36), 0.18), theme.text_secondary)),
            ItemKind::App => None,
        };
        let pill_reserve = if let Some((label, pbg, pfg)) = pill_info {
            let pr = RectF::new(rect.right() - 36.0, rect.y + 8.0, 28.0, 15.0);
            self.fill_round(pr, 4.0, pbg);
            self.draw_text(label, &self.fmt_pill, pr, pfg);
            32.0
        } else if item.pinned {
            self.fill_round(RectF::new(rect.right() - 14.0, rect.y + 10.0, 5.0, 5.0), 2.5, rgb(245, 158, 11));
            10.0
        } else {
            0.0
        };

        let tx = icon_box.right() + 10.0;
        let tw = (rect.right() - tx - 10.0 - pill_reserve).max(40.0);
        let title_col = if missing {
            theme.text_muted
        } else {
            theme.text_primary
        };
        self.draw_text(
            &item.name,
            &self.fmt_card_title,
            RectF::new(tx, rect.y + 10.0, tw, 20.0),
            title_col,
        );

        let live_usage = state
            .usage
            .as_ref()
            .and_then(|snap| match_account_for_item(snap, &item.name).map(|acc| (snap, acc)))
            .map(|(snap, acc)| acc.to_display(snap.warning_pct, snap.critical_pct, &snap.token_basis));

        let bar_color = |kind: BarKind| match kind {
            BarKind::Ok => rgb(34, 197, 94),
            BarKind::Warning => rgb(245, 158, 11),
            BarKind::Critical => rgb(239, 68, 68),
            BarKind::Share => rgb(56, 189, 248),
        };

        let (sub, sub_col) = if missing {
            ("Not found".to_string(), theme.text_muted)
        } else if let Some(ref u) = live_usage {
            let col = match u.bar_kind {
                BarKind::Critical => rgb(252, 165, 165),
                BarKind::Warning => rgb(253, 224, 71),
                BarKind::Ok => rgb(134, 239, 172),
                BarKind::Share => theme.text_secondary,
            };
            (u.text.clone(), col)
        } else if !item.subtitle.trim().is_empty() {
            (item.subtitle.trim().to_string(), theme.text_secondary)
        } else {
            let fallback = match item.kind {
                ItemKind::Cli => "Terminal command".to_string(),
                ItemKind::Uwp => "Windows App".to_string(),
                ItemKind::Url => "Web Link".to_string(),
                ItemKind::System => "System".to_string(),
                ItemKind::App => "Desktop".to_string(),
            };
            (fallback, theme.text_secondary)
        };
        let sub_tw = (rect.right() - tx - 10.0).max(40.0);
        self.draw_text(
            &sub,
            &self.fmt_card_sub,
            RectF::new(tx, rect.y + 30.0, sub_tw, 17.0),
            sub_col,
        );

        // Slim bottom usage/limit progress bar for tiles with live usage.
        if let Some(u) = live_usage {
            let bar_x = rect.x + 11.0;
            let bar_w = (rect.w - 22.0).max(20.0);
            let bar_y = rect.bottom() - 5.5;
            self.fill_round(
                RectF::new(bar_x, bar_y, bar_w, 2.5),
                1.25,
                with_alpha(rgb(255, 255, 255), 0.08),
            );
            if u.bar_frac > 0.005 {
                let fill_w = (bar_w * u.bar_frac).max(4.0);
                self.fill_round(
                    RectF::new(bar_x, bar_y, fill_w, 2.5),
                    1.25,
                    bar_color(u.bar_kind),
                );
            }
        }
    }

    fn draw_usage_card(
        &self,
        state: &AppState,
        theme: &Theme,
        snap: &UsageSnapshot,
        acc: &AccountUsage,
        rect: RectF,
        idx: usize,
    ) {
        let hovered = state.hover == HitTarget::UsageCard(idx);
        let five = acc.five_hour.to_bar(snap.warning_pct, snap.critical_pct, &snap.token_basis);
        let week = acc.weekly.to_bar(snap.warning_pct, snap.critical_pct, &snap.token_basis);
        let bar_color = |kind: BarKind| match kind {
            BarKind::Ok => rgb(34, 197, 94),
            BarKind::Warning => rgb(245, 158, 11),
            BarKind::Critical => rgb(239, 68, 68),
            BarKind::Share => rgb(56, 189, 248),
        };
        // The border follows whichever window is in worse shape.
        let worst = five.bar_kind.max(week.bar_kind);
        let border = if hovered {
            with_alpha(bar_color(worst), 0.80)
        } else if worst == BarKind::Critical {
            with_alpha(bar_color(worst), 0.45)
        } else {
            theme.card_border
        };
        self.fill_round(
            rect,
            8.0,
            if hovered {
                theme.card_hover
            } else {
                theme.card_bg
            },
        );
        self.stroke_round(rect, 8.0, border, if hovered { 1.3 } else { 1.0 });

        let idle = acc.five_hour.total_tokens <= 0.0 && acc.weekly.total_tokens <= 0.0;
        let note_w = if idle && acc.monthly_tokens > 0.0 { 78.0 } else { 0.0 };
        let title_w = if acc.split_pools.is_some() {
            (rect.w * 0.5 - 66.0).max(60.0)
        } else {
            rect.w - note_w - 24.0
        };
        self.draw_text(
            &acc.label,
            &self.fmt_card_title,
            RectF::new(rect.x + 12.0, rect.y + 3.5, title_w, 18.0),
            theme.text_primary,
        );
        if note_w > 0.0 {
            self.draw_text(
                &format!("30D {}", fmt_tokens(acc.monthly_tokens)),
                &self.fmt_card_sub,
                RectF::new(rect.right() - note_w - 10.0, rect.y + 5.0, note_w, 15.0),
                theme.text_muted,
            );
        }

        if let Some([g5, g7, c5, c7]) = &acc.split_pools {
            // Single Antigravity card with two side-by-side columns: Gemini | Claude/GPT.
            let mid_x = rect.x + rect.w * 0.5;
            self.fill_round(
                RectF::new(mid_x - 0.5, rect.y + 22.0, 1.0, rect.h - 28.0),
                0.5,
                with_alpha(rgb(255, 255, 255), 0.10),
            );
            let draw_half = |x0: f32, hw: f32, title: &str, w5: &crate::usage::WindowUsage, w7: &crate::usage::WindowUsage| {
                self.draw_text(
                    title,
                    &self.fmt_pill,
                    RectF::new(x0 + hw - 58.0, rect.y + 5.5, 58.0, 13.0),
                    theme.text_muted,
                );
                let val_w = 74.0;
                let bx = x0 + 21.0;
                let bw = (hw - 21.0 - val_w - 6.0).max(20.0);
                for (wlbl, wu, y) in [("5H", w5, rect.y + 21.5), ("7D", w7, rect.y + 36.0)] {
                    self.draw_text(
                        wlbl,
                        &self.fmt_pill,
                        RectF::new(x0, y, 20.0, 15.0),
                        theme.text_muted,
                    );
                    let track = RectF::new(bx, y + 5.5, bw, 5.0);
                    self.fill_round(track, 2.5, with_alpha(rgb(255, 255, 255), 0.08));
                    let (txt, fg) = if let (true, Some(left)) = (wu.is_quota, wu.pct_left) {
                        let used = wu.pct_used.unwrap_or((100.0 - left).clamp(0.0, 100.0));
                        let kind = if used >= snap.critical_pct {
                            BarKind::Critical
                        } else if used >= snap.warning_pct {
                            BarKind::Warning
                        } else {
                            BarKind::Ok
                        };
                        let frac = (left / 100.0).clamp(0.0, 1.0) as f32;
                        if frac > 0.005 {
                            self.fill_round(
                                RectF::new(track.x, track.y, (bw * frac).max(5.0), track.h),
                                2.5,
                                bar_color(kind),
                            );
                        }
                        let col = match kind {
                            BarKind::Critical => rgb(252, 165, 165),
                            BarKind::Warning => rgb(253, 224, 71),
                            BarKind::Ok => rgb(134, 239, 172),
                            BarKind::Share => theme.text_secondary,
                        };
                        let pct_str = crate::usage::fmt_pct(left);
                        let label = match crate::usage::time_until_short(wu.reset_at) {
                            Some(wait) => format!("{pct_str} · {wait}"),
                            None => pct_str,
                        };
                        (label, col)
                    } else {
                        ("—".to_string(), theme.text_muted)
                    };
                    self.draw_text(
                        &txt,
                        &self.fmt_pill,
                        RectF::new(bx + bw + 5.0, y, val_w, 15.0),
                        fg,
                    );
                }
            };
            let pad_x = 12.0;
            let hw = rect.w * 0.5 - pad_x - 6.0;
            draw_half(rect.x + pad_x, hw, "Gemini", g5, g7);
            draw_half(mid_x + 8.0, hw, "Claude/GPT", c5, c7);
            return;
        }

        let value_w = 150.0;
        let bar_x = rect.x + 38.0;
        let bar_w = (rect.w - 38.0 - value_w - 20.0).max(20.0);
        for (label, bar, y) in [("5H", &five, rect.y + 21.5), ("7D", &week, rect.y + 36.0)] {
            self.draw_text(
                label,
                &self.fmt_card_sub,
                RectF::new(rect.x + 12.0, y, 24.0, 15.0),
                theme.text_muted,
            );
            let track = RectF::new(bar_x, y + 5.5, bar_w, 5.0);
            self.fill_round(track, 2.5, with_alpha(rgb(255, 255, 255), 0.08));
            if bar.bar_frac > 0.005 {
                self.fill_round(
                    RectF::new(track.x, track.y, (bar_w * bar.bar_frac).max(5.0), track.h),
                    2.5,
                    bar_color(bar.bar_kind),
                );
            }
            let text_col = match bar.bar_kind {
                BarKind::Critical => rgb(252, 165, 165),
                BarKind::Warning => rgb(253, 224, 71),
                BarKind::Ok => rgb(134, 239, 172),
                BarKind::Share => theme.text_secondary,
            };
            self.draw_text(
                &bar.text,
                &self.fmt_card_sub,
                RectF::new(bar_x + bar_w + 8.0, y, value_w, 15.0),
                text_col,
            );
        }
    }

    pub fn render_panel(&mut self, hdc: HDC, px_w: i32, px_h: i32, state: &AppState) {
        if !self.ensure_surface(px_w, px_h) {
            return;
        }
        let scale = state.dpi_scale.max(0.5);
        let theme = Theme::from_name(&state.config.general.theme);
        let active_page_accent = state
            .pages
            .get(state.active_page)
            .map(|p| parse_hex_color(&p.accent, theme.accent))
            .unwrap_or(theme.accent);

        unsafe {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            if self.rt.BindDC(self.mem_dc, &bind_rect).is_err() {
                return;
            }
            self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&theme.bg));
        }

        let w = state.layout.width;
        let h = state.layout.height;

        // Regions
        self.fill_rect(RectF::new(0.0, 0.0, SIDEBAR_W, h - FOOTER_H), theme.sidebar_bg);
        self.fill_rect(RectF::new(0.0, 0.0, w, HEADER_H), theme.header_bg);
        self.fill_rect(RectF::new(0.0, h - FOOTER_H, w, FOOTER_H), theme.footer_bg);

        // Dividers
        self.draw_line(0.0, HEADER_H, w, HEADER_H, theme.divider, 1.0);
        self.draw_line(SIDEBAR_W, HEADER_H, SIDEBAR_W, h - FOOTER_H, theme.divider, 1.0);
        self.draw_line(0.0, h - FOOTER_H, w, h - FOOTER_H, theme.divider, 1.0);

        // Brand mark in header-left
        let bx = 18.0;
        let by = 19.0;
        self.fill_round(RectF::new(bx, by, 10.0, 10.0), 2.5, theme.text_primary);
        self.fill_round(RectF::new(bx + 12.0, by, 10.0, 10.0), 2.5, rgb(124, 92, 255));
        self.fill_round(RectF::new(bx, by + 12.0, 10.0, 10.0), 2.5, rgb(96, 165, 250));
        self.fill_round(RectF::new(bx + 12.0, by + 12.0, 10.0, 10.0), 2.5, theme.text_primary);
        self.draw_text(
            "LaunchDeck",
            &self.fmt_brand,
            RectF::new(48.0, 15.0, SIDEBAR_W - 56.0, 32.0),
            theme.text_primary,
        );

        // Search box
        let sr = state.layout.search_rect;
        self.fill_round(sr, 8.0, theme.search_bg);
        let search_border = if !state.search_query.is_empty() || state.hover == HitTarget::SearchBox {
            with_alpha(active_page_accent, 0.72)
        } else {
            theme.search_border
        };
        self.stroke_round(sr, 8.0, search_border, 1.2);
        // Magnifying glass vector
        let mx = sr.x + 16.0;
        let my = sr.y + sr.h * 0.5 - 1.0;
        self.stroke_round(RectF::new(mx - 5.0, my - 5.0, 10.0, 10.0), 5.0, theme.text_muted, 1.4);
        self.draw_line(mx + 3.6, my + 3.6, mx + 7.2, my + 7.2, theme.text_muted, 1.5);

        let text_rect = RectF::new(sr.x + 32.0, sr.y, sr.w - 64.0, sr.h);
        if state.search_query.is_empty() {
            self.draw_text(
                "Type to search apps and tools...",
                &self.fmt_search,
                text_rect,
                theme.text_muted,
            );
        } else {
            self.draw_text(&state.search_query, &self.fmt_search, text_rect, theme.text_primary);
        }
        if let Some(clr) = state.layout.clear_search_rect {
            if state.hover == HitTarget::ClearSearch {
                self.fill_round(clr, 6.0, theme.nav_hover);
            }
            self.draw_text("×", &self.fmt_btn, clr, theme.text_secondary);
        }

        // Header action buttons (Config, Reload, Close)
        let draw_hbtn = |r: RectF, btn: HeaderButton, is_close: bool| {
            let hovered = state.hover == HitTarget::HeaderBtn(btn);
            if hovered {
                self.fill_round(
                    r,
                    7.0,
                    if is_close { theme.danger_bg } else { theme.nav_hover },
                );
            }
            let c = if hovered && is_close {
                rgb(252, 165, 165)
            } else if hovered {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.5;
            match btn {
                HeaderButton::Config => {
                    // Crisp sliders / config icon
                    self.draw_line(cx - 5.5, cy - 3.5, cx + 5.5, cy - 3.5, c, 1.35);
                    self.draw_line(cx - 5.5, cy + 3.5, cx + 5.5, cy + 3.5, c, 1.35);
                    self.fill_round(RectF::new(cx - 2.5, cy - 5.5, 4.0, 4.0), 2.0, c);
                    self.fill_round(RectF::new(cx + 0.5, cy + 1.5, 4.0, 4.0), 2.0, c);
                }
                HeaderButton::Reload => {
                    self.stroke_round(RectF::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 5.0, c, 1.35);
                    self.draw_line(cx + 1.5, cy - 6.8, cx + 4.8, cy - 3.8, c, 1.35);
                    self.draw_line(cx + 1.5, cy - 1.2, cx + 4.8, cy - 3.8, c, 1.35);
                }
                HeaderButton::Close => {
                    self.draw_line(cx - 4.2, cy - 4.2, cx + 4.2, cy + 4.2, c, 1.45);
                    self.draw_line(cx + 4.2, cy - 4.2, cx - 4.2, cy + 4.2, c, 1.45);
                }
            }
        };
        draw_hbtn(state.layout.config_btn, HeaderButton::Config, false);
        draw_hbtn(state.layout.reload_btn, HeaderButton::Reload, false);
        draw_hbtn(state.layout.close_btn, HeaderButton::Close, true);

        // Left navigation rail
        let searching = !state.search_query.trim().is_empty();
        for nav in &state.layout.nav_items {
            let page = &state.pages[nav.page_idx];
            let active = !searching && state.active_page == nav.page_idx;
            let hovered = state.hover == HitTarget::Nav(nav.page_idx);
            let p_accent = parse_hex_color(&page.accent, theme.accent);

            if active {
                self.fill_round(nav.rect, 8.0, with_alpha(p_accent, 0.16));
                self.fill_round(
                    RectF::new(nav.rect.x + 2.0, nav.rect.y + 8.0, 3.0, nav.rect.h - 16.0),
                    1.5,
                    p_accent,
                );
            } else if hovered {
                self.fill_round(nav.rect, 8.0, theme.nav_hover);
            }

            let icon_col = if active {
                p_accent
            } else if hovered {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            self.draw_nav_icon(&page.icon, nav.rect.x + 20.0, nav.rect.y + nav.rect.h * 0.5, icon_col);
            self.draw_text(
                &page.title,
                &self.fmt_nav,
                RectF::new(nav.rect.x + 36.0, nav.rect.y, nav.rect.w - 44.0, nav.rect.h),
                if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                },
            );
        }

        // Scrollable main content area with axis-aligned clip
        let cr = state.layout.content_rect;
        unsafe {
            self.rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: cr.x,
                    top: cr.y,
                    right: cr.right(),
                    bottom: cr.bottom(),
                },
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }

        if state.displayed_items.is_empty() {
            let msg = if searching {
                "No matching apps or tools found."
            } else if state.active_page == 0 {
                "No pinned items yet. Right-click any tile and choose Pin."
            } else {
                "No items in this page. Edit config.toml to add entries."
            };
            self.draw_text(msg, &self.fmt_empty, cr, theme.text_muted);
        } else {
            let sy = state.scroll_y;
            if let Some((ref text, br)) = state.layout.page_banner {
                let draw_br = RectF::new(br.x, cr.y + br.y - sy, br.w, br.h);
                if draw_br.bottom() >= cr.y && draw_br.y <= cr.bottom() {
                    let banner_col = if let Some(snap) = &state.usage {
                        let is_ai = state
                            .pages
                            .get(state.active_page)
                            .map(|p| p.id == "tools")
                            .unwrap_or(false);
                        if is_ai && snap.online && snap.critical_count > 0 {
                            rgb(239, 68, 68)
                        } else if is_ai && snap.online && snap.warning_count > 0 {
                            rgb(245, 158, 11)
                        } else {
                            active_page_accent
                        }
                    } else {
                        active_page_accent
                    };
                    self.fill_round(draw_br, 7.0, with_alpha(banner_col, 0.10));
                    self.stroke_round(draw_br, 7.0, with_alpha(banner_col, 0.28), 1.0);
                    self.fill_round(
                        RectF::new(draw_br.x + 8.0, draw_br.y + 8.0, 3.0, draw_br.h - 16.0),
                        1.5,
                        banner_col,
                    );
                    self.draw_text(
                        text,
                        &self.fmt_card_sub,
                        RectF::new(draw_br.x + 18.0, draw_br.y, draw_br.w - 26.0, draw_br.h),
                        theme.text_secondary,
                    );
                }
            }
            if let (Some(sr), Some(snap)) = (state.layout.usage_fleet_strip, state.usage.as_ref()) {
                let draw_sr = RectF::new(sr.x, cr.y + sr.y - sy, sr.w, sr.h);
                if draw_sr.bottom() >= cr.y && draw_sr.y <= cr.bottom() {
                    self.fill_round(draw_sr, 7.0, with_alpha(rgb(255, 255, 255), 0.035));
                    self.stroke_round(draw_sr, 7.0, theme.card_border, 1.0);
                    let mut strip_text = format!(
                        "1H: {}   ·   5H: {}   ·   1D: {}   ·   7D: {}   ·   30D: {}   ·   Basis: {}",
                        fmt_tokens(snap.total_1h),
                        fmt_tokens(snap.total_5h),
                        fmt_tokens(snap.total_1d),
                        fmt_tokens(snap.total_7d),
                        fmt_tokens(snap.total_30d),
                        snap.token_basis.to_ascii_uppercase(),
                    );
                    if snap.critical_count > 0 {
                        strip_text.push_str(&format!("   ·   {} CRITICAL", snap.critical_count));
                    } else if snap.warning_count > 0 {
                        strip_text.push_str(&format!("   ·   {} WARNING", snap.warning_count));
                    }
                    self.draw_text(
                        &strip_text,
                        &self.fmt_footer,
                        RectF::new(draw_sr.x + 12.0, draw_sr.y, draw_sr.w - 24.0, draw_sr.h),
                        theme.text_primary,
                    );
                }
            }
            if let Some(snap) = &state.usage {
                for &(uidx, urect) in &state.layout.usage_cards {
                    let draw_r = RectF::new(urect.x, cr.y + urect.y - sy, urect.w, urect.h);
                    if draw_r.bottom() < cr.y || draw_r.y > cr.bottom() {
                        continue;
                    }
                    if let Some(acc) = snap.accounts.get(uidx) {
                        self.draw_usage_card(state, &theme, snap, acc, draw_r, uidx);
                    }
                }
            }
            for sec in &state.layout.sections {
                let y = cr.y + sec.y - sy;
                if y + 28.0 < cr.y || y > cr.bottom() {
                    continue;
                }
                self.draw_text(
                    &sec.title,
                    &self.fmt_section,
                    RectF::new(cr.x + 20.0, y, cr.w - 40.0, 22.0),
                    theme.text_muted,
                );
            }

            let card_accent = if searching {
                theme.accent
            } else {
                active_page_accent
            };

            let cards = state.layout.cards.clone();
            for cl in cards {
                let draw_r = RectF::new(cl.rect.x, cr.y + cl.rect.y - sy, cl.rect.w, cl.rect.h);
                if draw_r.bottom() < cr.y || draw_r.y > cr.bottom() {
                    continue;
                }
                let item = &state.displayed_items[cl.item_idx];
                let missing = state.displayed_missing.get(cl.item_idx).copied().unwrap_or(false);
                self.draw_card(state, &theme, item, draw_r, cl.item_idx, missing, card_accent);
            }
        }

        unsafe {
            self.rt.PopAxisAlignedClip();
        }

        // Scrollbar indicator (only when scrollable)
        if state.layout.max_scroll > 1.0 {
            let track = RectF::new(cr.right() - 8.0, cr.y + 8.0, 4.0, cr.h - 16.0);
            self.fill_round(track, 2.0, theme.scroll_track);
            let ratio = (cr.h / state.layout.total_content_h).clamp(0.12, 1.0);
            let thumb_h = (track.h * ratio).max(28.0);
            let frac = (state.scroll_y / state.layout.max_scroll).clamp(0.0, 1.0);
            let thumb_y = track.y + frac * (track.h - thumb_h);
            self.fill_round(RectF::new(track.x, thumb_y, track.w, thumb_h), 2.0, theme.scroll_thumb);
        }

        // Footer bar status & quick buttons
        let status = if let Some(err) = &state.status_error {
            err.clone()
        } else {
            let hk = if state.active_hotkey_label.is_empty() {
                "Tray"
            } else {
                &state.active_hotkey_label
            };
            format!(
                "{hk}  ·  {} pages  ·  {} apps  ·  Edge: {}  ·  Right-click tile for options",
                state.pages.len(),
                state.total_apps_count(),
                state.edge_label(),
            )
        };
        self.draw_text(
            &status,
            &self.fmt_footer,
            RectF::new(16.0, h - FOOTER_H, (w - 330.0).max(120.0), FOOTER_H),
            if state.status_error.is_some() {
                rgb(252, 165, 165)
            } else {
                theme.text_muted
            },
        );

        for (btn, r) in &state.layout.footer_btns {
            let hovered = state.hover == HitTarget::FooterBtn(*btn);
            self.fill_round(
                *r,
                6.0,
                if hovered {
                    theme.card_hover
                } else {
                    theme.card_bg
                },
            );
            self.stroke_round(*r, 6.0, if hovered { theme.card_border_hover } else { theme.card_border }, 1.0);
            let label = match btn {
                FooterButton::Files => "Files",
                FooterButton::Terminal => "Terminal",
                FooterButton::Settings => "Settings",
                FooterButton::Lock => "Lock",
            };
            self.draw_text(
                label,
                &self.fmt_btn,
                *r,
                if hovered {
                    theme.text_primary
                } else {
                    theme.text_secondary
                },
            );
        }

        unsafe {
            let _ = self.rt.EndDraw(None, None);
            let _ = BitBlt(hdc, 0, 0, px_w, px_h, self.mem_dc, 0, 0, SRCCOPY);
        }
    }

    pub fn render_edge_button(&mut self, hdc: HDC, px_w: i32, px_h: i32, state: &AppState) {
        if state.config.general.edge_button == EdgePosition::Island {
            // Island renders via `render_island_layered()` (UpdateLayeredWindow).
            return;
        }
        if !self.ensure_surface(px_w, px_h) {
            return;
        }
        let scale = state.edge_dpi_scale.max(0.5);
        let lw = px_w as f32 / scale;
        let lh = px_h as f32 / scale;
        let theme = Theme::from_name(&state.config.general.theme);

        unsafe {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            if self.rt.BindDC(self.mem_dc, &bind_rect).is_err() {
                return;
            }
            self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            self.rt.BeginDraw();
            let bg = if state.edge_hovered || state.panel_visible {
                theme.edge_hover_bg
            } else {
                theme.edge_bg
            };
            self.rt.Clear(Some(&bg));
        }

        // Accent bar hugging the screen edge
        let (bar_x, cx) = match state.config.general.edge_button {
            EdgePosition::Left => (0.0, 2.5 + (lw - 2.5) * 0.5),
            _ => (lw - 2.5, (lw - 2.5) * 0.5),
        };
        let bar_col = if state.edge_hovered || state.panel_visible {
            rgb(124, 92, 255)
        } else {
            theme.edge_border
        };
        self.fill_round(RectF::new(bar_x, 14.0, 2.5, (lh - 28.0).max(16.0)), 1.25, bar_col);

        // Centered 2x2 micro-grid indicator dots inside the free edge area
        let cy = lh * 0.5;
        let dot_col = if state.edge_hovered || state.panel_visible {
            theme.text_primary
        } else {
            theme.text_secondary
        };
        self.fill_round(RectF::new(cx - 3.6, cy - 8.5, 3.0, 3.0), 0.9, dot_col);
        self.fill_round(RectF::new(cx + 0.6, cy - 8.5, 3.0, 3.0), 0.9, rgb(124, 92, 255));
        self.fill_round(RectF::new(cx - 3.6, cy - 4.3, 3.0, 3.0), 0.9, theme.accent);
        self.fill_round(RectF::new(cx + 0.6, cy - 4.3, 3.0, 3.0), 0.9, dot_col);
        // Subtle grip pips below
        self.fill_round(RectF::new(cx - 1.3, cy + 4.5, 2.6, 2.6), 1.3, with_alpha(dot_col, 0.55));
        self.fill_round(RectF::new(cx - 1.3, cy + 9.8, 2.6, 2.6), 1.3, with_alpha(dot_col, 0.4));

        // Thin outer frame
        self.stroke_round(RectF::new(0.5, 0.5, lw - 1.0, lh - 1.0), 4.0, with_alpha(bar_col, 0.35), 1.0);

        unsafe {
            let _ = self.rt.EndDraw(None, None);
            let _ = BitBlt(hdc, 0, 0, px_w, px_h, self.mem_dc, 0, 0, SRCCOPY);
        }
    }

    fn ensure_island_rt(&mut self) -> Option<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)> {
        if let Some(pair) = &self.island_rt {
            return Some(pair.clone());
        }
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = self.d2d_factory.CreateDCRenderTarget(&props).ok()?;
            // Grayscale AA avoids ClearType alpha-fringing on transparent layered windows.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&rgb(255, 255, 255), None).ok()?;
            self.island_rt = Some((rt.clone(), brush.clone()));
            Some((rt, brush))
        }
    }

    /// Separate tiny DIB surface for the layered Dynamic Island so it never thrashes the Panel surface.
    fn ensure_island_surface(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.island_dc.is_invalid() && !self.island_bmp.is_invalid() && self.island_w == w && self.island_h == h {
            return true;
        }
        unsafe {
            if !self.island_bmp.is_invalid() {
                let _ = DeleteObject(self.island_bmp);
                self.island_bmp = HBITMAP::default();
            }
            if self.island_dc.is_invalid() {
                self.island_dc = CreateCompatibleDC(None);
                if self.island_dc.is_invalid() {
                    return false;
                }
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(self.island_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return false;
            };
            SelectObject(self.island_dc, bmp);
            self.island_bmp = bmp;
            self.island_w = w;
            self.island_h = h;
            true
        }
    }

    /// Renders the Dynamic Island capsule using `UpdateLayeredWindow` for smooth per-pixel AA corners.
    pub fn render_island_layered(
        &mut self,
        hwnd: HWND,
        x: i32,
        y: i32,
        px_w: i32,
        px_h: i32,
        state: &AppState,
    ) {
        if !self.ensure_island_surface(px_w, px_h) {
            return;
        }
        let Some((rt, brush)) = self.ensure_island_rt() else {
            return;
        };
        let scale = state.edge_dpi_scale.max(0.5);
        let lw = px_w as f32 / scale;
        let lh = px_h as f32 / scale;
        let pad = 3.0f32; // tight transparent margin for soft drop shadow + smooth AA rim
        let pill = RectF::new(pad, 2.0, (lw - pad * 2.0).max(40.0), (lh - 7.0).max(18.0));
        let hovered = state.edge_hovered;
        let open = state.panel_visible;
        let rad = if hovered && !open { 18.0 } else { pill.h * 0.5 };

        let (pills, worst) = state
            .usage
            .as_ref()
            .filter(|s| s.online)
            .map(island_pills)
            .unwrap_or_else(|| (Vec::new(), BarKind::Share));
        let age_label = state
            .usage
            .as_ref()
            .and_then(|s| fmt_age(s.captured_at));

        let status_col = |kind: BarKind| match kind {
            BarKind::Critical => rgb(239, 68, 68),
            BarKind::Warning => rgb(245, 158, 11),
            BarKind::Ok => rgb(34, 197, 94),
            BarKind::Share => rgb(100, 116, 139),
        };
        let beacon = status_col(worst);

        let fill_rr = |r: RectF, rd: f32, c: D2D1_COLOR_F| unsafe {
            brush.SetColor(&c);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    radiusX: rd,
                    radiusY: rd,
                },
                &brush,
            );
        };
        let stroke_rr = |r: RectF, rd: f32, c: D2D1_COLOR_F, w: f32| unsafe {
            brush.SetColor(&c);
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    radiusX: rd,
                    radiusY: rd,
                },
                &brush,
                w,
                None,
            );
        };
        let draw_txt = |text: &str, fmt: &IDWriteTextFormat, r: RectF, c: D2D1_COLOR_F| {
            if text.is_empty() {
                return;
            }
            let hs = HSTRING::from(text);
            unsafe {
                brush.SetColor(&c);
                rt.DrawText(
                    hs.as_wide(),
                    fmt,
                    &D2D_RECT_F {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        };

        unsafe {
            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            if rt.BindDC(self.island_dc, &bind_rect).is_err() {
                return;
            }
            rt.SetDpi(96.0 * scale, 96.0 * scale);
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
        }

        // Soft layered shadow underneath the capsule.
        fill_rr(
            RectF::new(pill.x - 1.5, pill.y + 2.5, pill.w + 3.0, pill.h + 2.0),
            rad + 1.5,
            rgba(0, 0, 0, 0.30),
        );
        fill_rr(
            RectF::new(pill.x, pill.y + 1.5, pill.w, pill.h + 0.5),
            rad,
            rgba(0, 0, 0, 0.25),
        );

        // Obsidian capsule body
        let obsidian = if open {
            rgba(12, 14, 20, 0.98)
        } else if hovered {
            rgba(10, 11, 16, 0.98)
        } else {
            rgba(7, 8, 11, 0.96)
        };
        fill_rr(pill, rad, obsidian);

        let rim = if open {
            with_alpha(rgb(124, 92, 255), 0.78)
        } else if hovered && worst >= BarKind::Warning {
            with_alpha(beacon, 0.75)
        } else if hovered {
            rgba(255, 255, 255, 0.26)
        } else if worst == BarKind::Critical {
            with_alpha(rgb(239, 68, 68), 0.62)
        } else {
            rgba(255, 255, 255, 0.16)
        };
        stroke_rr(pill, rad, rim, 1.15);

        // Left LaunchDeck 2x2 glyph (compact 8x8 when idle/open, 10x10 when expanded)
        let expanded = hovered && !open && !pills.is_empty();
        let gx = pill.x + if expanded { 14.0 } else { 8.0 };
        let g_sq = if expanded { 4.3 } else { 3.5 };
        let g_gap = if expanded { 5.6 } else { 4.5 };
        let g_tot = g_gap + g_sq;
        let gy = if expanded { pill.y + 11.0 } else { pill.y + (pill.h - g_tot) * 0.5 };
        let g_rad = if expanded { 1.1 } else { 0.9 };
        fill_rr(RectF::new(gx, gy, g_sq, g_sq), g_rad, rgb(243, 245, 250));
        fill_rr(RectF::new(gx + g_gap, gy, g_sq, g_sq), g_rad, rgb(124, 92, 255));
        fill_rr(RectF::new(gx, gy + g_gap, g_sq, g_sq), g_rad, rgb(96, 165, 250));
        fill_rr(RectF::new(gx + g_gap, gy + g_gap, g_sq, g_sq), g_rad, rgb(243, 245, 250));

        if pills.is_empty() {
            let content_x = gx + 17.0;
            let content_w = (pill.right() - 12.0 - content_x).max(40.0);
            let label = if state.usage_loading {
                "Reading…".to_string()
            } else if open {
                "LaunchDeck".to_string()
            } else {
                "LaunchDeck".to_string()
            };
            draw_txt(
                &label,
                &self.fmt_pill,
                RectF::new(content_x, pill.y, content_w, pill.h),
                rgb(218, 224, 238),
            );
        } else if expanded {
            // Expanded hover peek: Row 1 = CL & CX (wide); Row 2 = A1, A2, A3, A4 (4 Antigravity accounts).
            let inner_x = pill.x + 14.0;
            let inner_w = (pill.w - 28.0).max(120.0);

            let top_pills: Vec<_> = pills.iter().filter(|p| p.0 == "CL" || p.0 == "CX").collect();
            let ag_pills: Vec<_> = pills.iter().filter(|p| p.0.starts_with('A')).collect();

            // Row 1: header glyph is on left, so offset CL/CX neatly beside it.
            let r1_x = gx + 18.0;
            let r1_w = (pill.right() - 14.0 - r1_x).max(100.0);
            if !top_pills.is_empty() {
                let gap = 12.0;
                let cw = (r1_w - gap * (top_pills.len() as f32 - 1.0)) / (top_pills.len() as f32);
                for (i, (short, tag, val, frac, kind)) in top_pills.iter().enumerate() {
                    let col = status_col(*kind);
                    let cx = r1_x + (i as f32) * (cw + gap);
                    let text = if tag.is_empty() {
                        format!("{short} {val}")
                    } else {
                        format!("{short} {tag} {val}")
                    };
                    let fg = match kind {
                        BarKind::Critical => rgb(252, 165, 165),
                        BarKind::Warning => rgb(253, 224, 71),
                        BarKind::Ok => rgb(232, 236, 246),
                        BarKind::Share => rgb(156, 163, 175),
                    };
                    draw_txt(&text, &self.fmt_pill, RectF::new(cx, pill.y + 6.0, cw, 13.0), fg);
                    let by = pill.y + 21.0;
                    fill_rr(RectF::new(cx, by, cw, 3.5), 1.75, rgba(255, 255, 255, 0.14));
                    if *frac > 0.005 {
                        fill_rr(RectF::new(cx, by, (cw * *frac).max(3.5), 3.5), 1.75, col);
                    }
                }
            }

            // Subtle horizontal divider between primary providers and Antigravity 1–4.
            fill_rr(
                RectF::new(inner_x, pill.y + 31.0, inner_w, 1.0),
                0.5,
                rgba(255, 255, 255, 0.09),
            );

            // Row 2: A1, A2, A3, A4
            if !ag_pills.is_empty() {
                let gap = 8.0;
                let n = ag_pills.len() as f32;
                let cw = (inner_w - gap * (n - 1.0)) / n;
                for (i, (short, _tag, val, frac, kind)) in ag_pills.iter().enumerate() {
                    let col = status_col(*kind);
                    let cx = inner_x + (i as f32) * (cw + gap);
                    let text = format!("{short} {val}");
                    let fg = match kind {
                        BarKind::Critical => rgb(252, 165, 165),
                        BarKind::Warning => rgb(253, 224, 71),
                        BarKind::Ok => rgb(167, 243, 208),
                        BarKind::Share => rgb(148, 163, 184),
                    };
                    draw_txt(&text, &self.fmt_pill, RectF::new(cx, pill.y + 37.0, cw, 13.0), fg);
                    let by = pill.y + 52.0;
                    fill_rr(RectF::new(cx + 1.0, by, cw - 2.0, 3.5), 1.75, rgba(255, 255, 255, 0.14));
                    if *frac > 0.005 {
                        fill_rr(RectF::new(cx + 1.0, by, ((cw - 2.0) * *frac).max(3.5), 3.5), 1.75, col);
                    }
                }
            }

            let footer_note = if state.usage_loading {
                "Updating limits · click to open".to_string()
            } else if let Some(age) = age_label {
                format!("Updated {age} · click to open")
            } else {
                "Click to open LaunchDeck".to_string()
            };
            draw_txt(
                &footer_note,
                &self.fmt_pill,
                RectF::new(inner_x, pill.bottom() - 16.0, inner_w, 12.0),
                rgb(148, 163, 184),
            );
        } else {
            // Ultra-tiny 74x28 Dynamic Island: glyph + 6 tight status LEDs (CL, CX | A1..A4).
            let mid_y = pill.y + pill.h * 0.5;
            let mut x_cur = gx + g_tot + 3.0;
            let top_pills: Vec<_> = pills.iter().filter(|p| p.0 == "CL" || p.0 == "CX").collect();
            let ag_pills: Vec<_> = pills.iter().filter(|p| p.0.starts_with('A')).collect();
            let avail_dots = (top_pills.len() + ag_pills.len()).max(1);
            let sep_w = if !top_pills.is_empty() && !ag_pills.is_empty() { 4.0 } else { 0.0 };
            let avail_w = (pill.right() - 7.0 - x_cur - sep_w).max(20.0);
            let step = (avail_w / avail_dots as f32).min(6.4);
            let dot_sz = 4.2f32;

            let draw_dot = |cx: f32, kind: BarKind| {
                let col = status_col(kind);
                let dy = mid_y - dot_sz * 0.5;
                if kind >= BarKind::Warning {
                    fill_rr(
                        RectF::new(cx - 1.2, dy - 1.2, dot_sz + 2.4, dot_sz + 2.4),
                        (dot_sz + 2.4) * 0.5,
                        with_alpha(col, 0.30),
                    );
                }
                fill_rr(RectF::new(cx, dy, dot_sz, dot_sz), dot_sz * 0.5, col);
            };

            for p in &top_pills {
                draw_dot(x_cur + (step - dot_sz) * 0.5, p.4);
                x_cur += step;
            }
            if !top_pills.is_empty() && !ag_pills.is_empty() {
                fill_rr(RectF::new(x_cur + 1.5, mid_y - 3.0, 0.9, 6.0), 0.45, rgba(255, 255, 255, 0.16));
                x_cur += sep_w;
            }
            for p in &ag_pills {
                draw_dot(x_cur + (step - dot_sz) * 0.5, p.4);
                x_cur += step;
            }
        }

        unsafe {
            let _ = rt.EndDraw(None, None);
            let pt_dst = POINT { x, y };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: px_w, cy: px_h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                self.island_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.release_surface();
        unsafe {
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.island_bmp.is_invalid() {
                let _ = DeleteObject(self.island_bmp);
            }
            if !self.island_dc.is_invalid() {
                let _ = DeleteDC(self.island_dc);
            }
        }
    }
}
