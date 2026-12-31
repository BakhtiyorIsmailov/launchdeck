use crate::catalog::make_badge;
use crate::config::{EdgePosition, ItemConfig, ItemKind};
use crate::icons::IconCache;
use crate::theme::{parse_hex_color, rgb, rgba, with_alpha, Theme};
use crate::ui::{
    compute_island_bands, AppState, FooterButton, HeaderButton, HitTarget, RectF, FOOTER_H,
    HEADER_H, SIDEBAR_W,
};
use crate::news::NewsItem;
use crate::sessions::session_badge;
use crate::usage::{
    fmt_age, fmt_pct, fmt_tokens, island_dual_pills, island_pills, match_account_for_item, time_until_short_at,
    unix_now, AccountUsage, AgentSession, BarKind, UsageSnapshot,
};
use crate::weather::{local_clock_strings, WeatherIcon};
use std::mem::size_of;
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTypography,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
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
    dwrite_factory: IDWriteFactory,
    tnum_typo: Option<IDWriteTypography>,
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
    ticker_cache_key: i64,
    ticker_joined: String,
    ticker_loop_w: f32,
    ticker_spans: Vec<(f32, f32, usize)>,
}

fn bar_color(theme: &Theme, kind: BarKind) -> D2D1_COLOR_F {
    match kind {
        BarKind::Ok => theme.status_ok,
        BarKind::Warning => theme.status_warn,
        BarKind::Critical => theme.status_crit,
        BarKind::Share => theme.status_share,
    }
}

fn status_text_color(theme: &Theme, kind: BarKind) -> D2D1_COLOR_F {
    match kind {
        BarKind::Ok => theme.text_ok,
        BarKind::Warning => theme.text_warn,
        BarKind::Critical => theme.text_crit,
        BarKind::Share => theme.text_secondary,
    }
}

fn fill_rr(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, r: RectF, rad: f32, c: D2D1_COLOR_F) {
    unsafe {
        brush.SetColor(&c);
        rt.FillRoundedRectangle(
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
            brush,
        );
    }
}

fn stroke_rr(rt: &ID2D1DCRenderTarget, brush: &ID2D1SolidColorBrush, r: RectF, rad: f32, c: D2D1_COLOR_F, width: f32) {
    unsafe {
        brush.SetColor(&c);
        rt.DrawRoundedRectangle(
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
            brush,
            width,
            None,
        );
    }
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

            let tnum_typo = dwrite_factory.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });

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
                dwrite_factory,
                tnum_typo,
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
                ticker_cache_key: -1,
                ticker_joined: String::new(),
                ticker_loop_w: 0.0,
                ticker_spans: Vec::new(),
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
        fill_rr(&self.rt, &self.brush, r, rad, c);
    }

    fn stroke_round(&self, r: RectF, rad: f32, c: D2D1_COLOR_F, width: f32) {
        stroke_rr(&self.rt, &self.brush, r, rad, c, width);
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

    fn draw_text_on(
        &self,
        rt: &ID2D1DCRenderTarget,
        brush: &ID2D1SolidColorBrush,
        text: &str,
        fmt: &IDWriteTextFormat,
        r: RectF,
        c: D2D1_COLOR_F,
        tabular: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let hs = HSTRING::from(text);
        let wide = hs.as_wide();
        unsafe {
            brush.SetColor(&c);
            if tabular && text.bytes().any(|b| b.is_ascii_digit()) {
                if let Some(typo) = &self.tnum_typo {
                    if let Ok(layout) = self.dwrite_factory.CreateTextLayout(wide, fmt, r.w.max(1.0), r.h.max(1.0)) {
                        let _ = layout.SetTypography(
                            typo,
                            DWRITE_TEXT_RANGE {
                                startPosition: 0,
                                length: wide.len() as u32,
                            },
                        );
                        rt.DrawTextLayout(
                            D2D_POINT_2F { x: r.x, y: r.y },
                            &layout,
                            brush,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                        return;
                    }
                }
            }
            rt.DrawText(
                wide,
                fmt,
                &D2D_RECT_F {
                    left: r.x,
                    top: r.y,
                    right: r.right(),
                    bottom: r.bottom(),
                },
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    fn draw_text(&self, text: &str, fmt: &IDWriteTextFormat, r: RectF, c: D2D1_COLOR_F) {
        self.draw_text_on(&self.rt, &self.brush, text, fmt, r, c, false);
    }

    fn draw_text_tnum(&self, text: &str, fmt: &IDWriteTextFormat, r: RectF, c: D2D1_COLOR_F) {
        self.draw_text_on(&self.rt, &self.brush, text, fmt, r, c, true);
    }

    fn draw_ring(
        &self,
        rt: &ID2D1DCRenderTarget,
        brush: &ID2D1SolidColorBrush,
        cx: f32,
        cy: f32,
        radius: f32,
        frac: f32,
        track_c: D2D1_COLOR_F,
        fg_c: D2D1_COLOR_F,
        stroke_w: f32,
    ) {
        stroke_rr(
            rt,
            brush,
            RectF::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            radius,
            track_c,
            stroke_w,
        );
        let frac = frac.clamp(0.0, 1.0);
        if frac <= 0.01 {
            return;
        }
        if frac >= 0.995 {
            stroke_rr(
                rt,
                brush,
                RectF::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
                radius,
                fg_c,
                stroke_w,
            );
            return;
        }
        let start_a = -std::f32::consts::FRAC_PI_2;
        let end_a = start_a + frac * std::f32::consts::TAU;
        let p0 = D2D_POINT_2F {
            x: cx + radius * start_a.cos(),
            y: cy + radius * start_a.sin(),
        };
        let p1 = D2D_POINT_2F {
            x: cx + radius * end_a.cos(),
            y: cy + radius * end_a.sin(),
        };
        unsafe {
            let Ok(geo) = self.d2d_factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p1,
                size: D2D_SIZE_F {
                    width: radius,
                    height: radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if frac > 0.5 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                brush.SetColor(&fg_c);
                rt.DrawGeometry(&geo, brush, stroke_w, None);
            }
        }
    }

    fn fill_notch_shape(
        &self,
        rt: &ID2D1DCRenderTarget,
        brush: &ID2D1SolidColorBrush,
        r: RectF,
        rad: f32,
        c: D2D1_COLOR_F,
        stroke: Option<(D2D1_COLOR_F, f32)>,
    ) {
        let rad = rad.min(r.h * 0.85).min(r.w * 0.5);
        unsafe {
            let Ok(geo) = self.d2d_factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: r.x, y: r.y }, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(D2D_POINT_2F { x: r.right(), y: r.y });
            sink.AddLine(D2D_POINT_2F { x: r.right(), y: r.bottom() - rad });
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: D2D_POINT_2F { x: r.right() - rad, y: r.bottom() },
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.AddLine(D2D_POINT_2F { x: r.x + rad, y: r.bottom() });
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: D2D_POINT_2F { x: r.x, y: r.bottom() - rad },
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                brush.SetColor(&c);
                rt.FillGeometry(&geo, brush, None);
                if let Some((sc, sw)) = stroke {
                    brush.SetColor(&sc);
                    rt.DrawGeometry(&geo, brush, sw, None);
                }
            }
        }
    }

    fn draw_weather_icon(
        &self,
        rt: &ID2D1DCRenderTarget,
        brush: &ID2D1SolidColorBrush,
        icon: WeatherIcon,
        cx: f32,
        cy: f32,
        cutout_bg: D2D1_COLOR_F,
    ) {
        let line = |x1: f32, y1: f32, x2: f32, y2: f32, c: D2D1_COLOR_F, w: f32| unsafe {
            brush.SetColor(&c);
            rt.DrawLine(D2D_POINT_2F { x: x1, y: y1 }, D2D_POINT_2F { x: x2, y: y2 }, brush, w, None);
        };
        match icon {
            WeatherIcon::ClearDay => {
                let sun = rgb(251, 191, 36);
                fill_rr(rt, brush, RectF::new(cx - 3.4, cy - 3.4, 6.8, 6.8), 3.4, sun);
                for a in 0..8 {
                    let ang = (a as f32) * std::f32::consts::FRAC_PI_4;
                    line(cx + ang.cos() * 4.8, cy + ang.sin() * 4.8, cx + ang.cos() * 6.4, cy + ang.sin() * 6.4, sun, 1.1);
                }
            }
            WeatherIcon::ClearNight => {
                let moon = rgb(196, 181, 253);
                fill_rr(rt, brush, RectF::new(cx - 4.0, cy - 4.0, 8.0, 8.0), 4.0, moon);
                fill_rr(rt, brush, RectF::new(cx - 1.2, cy - 5.2, 6.8, 6.8), 3.4, cutout_bg);
            }
            WeatherIcon::Rain => {
                let c = rgb(148, 163, 184);
                fill_rr(rt, brush, RectF::new(cx - 5.5, cy - 3.8, 11.0, 5.2), 2.6, c);
                let drop = rgb(56, 189, 248);
                line(cx - 3.0, cy + 2.6, cx - 4.0, cy + 5.6, drop, 1.2);
                line(cx + 0.2, cy + 2.6, cx - 0.8, cy + 5.6, drop, 1.2);
                line(cx + 3.4, cy + 2.6, cx + 2.4, cy + 5.6, drop, 1.2);
            }
            WeatherIcon::Snow => {
                let c = rgb(224, 242, 254);
                fill_rr(rt, brush, RectF::new(cx - 5.5, cy - 3.8, 11.0, 5.2), 2.6, rgb(148, 163, 184));
                fill_rr(rt, brush, RectF::new(cx - 3.8, cy + 2.8, 2.0, 2.0), 1.0, c);
                fill_rr(rt, brush, RectF::new(cx - 0.8, cy + 4.0, 2.0, 2.0), 1.0, c);
                fill_rr(rt, brush, RectF::new(cx + 2.4, cy + 2.8, 2.0, 2.0), 1.0, c);
            }
            WeatherIcon::Storm => {
                fill_rr(rt, brush, RectF::new(cx - 5.5, cy - 4.2, 11.0, 5.2), 2.6, rgb(100, 116, 139));
                let bolt = rgb(250, 204, 21);
                line(cx + 0.5, cy + 1.0, cx - 1.8, cy + 3.8, bolt, 1.3);
                line(cx - 1.8, cy + 3.8, cx + 1.2, cy + 3.8, bolt, 1.3);
                line(cx + 1.2, cy + 3.8, cx - 1.0, cy + 6.4, bolt, 1.3);
            }
            WeatherIcon::Fog => {
                let c = rgb(148, 163, 184);
                line(cx - 5.0, cy - 2.2, cx + 5.0, cy - 2.2, c, 1.3);
                line(cx - 6.0, cy + 0.5, cx + 6.0, cy + 0.5, c, 1.3);
                line(cx - 4.0, cy + 3.2, cx + 4.0, cy + 3.2, c, 1.3);
            }
            _ => {
                let c = rgb(186, 198, 216);
                fill_rr(rt, brush, RectF::new(cx - 5.6, cy - 1.8, 11.2, 5.4), 2.7, c);
                fill_rr(rt, brush, RectF::new(cx - 3.6, cy - 4.4, 6.4, 5.2), 2.6, c);
            }
        }
    }

    fn draw_media_glyph(
        &self,
        rt: &ID2D1DCRenderTarget,
        brush: &ID2D1SolidColorBrush,
        kind: &str,
        r: RectF,
        c: D2D1_COLOR_F,
    ) {
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let tri = |pts: [(f32, f32); 3]| unsafe {
            let Ok(geo) = self.d2d_factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(D2D_POINT_2F { x: pts[1].0, y: pts[1].1 });
            sink.AddLine(D2D_POINT_2F { x: pts[2].0, y: pts[2].1 });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                brush.SetColor(&c);
                rt.FillGeometry(&geo, brush, None);
            }
        };
        match kind {
            "prev" => {
                fill_rr(rt, brush, RectF::new(cx - 4.2, cy - 4.0, 1.6, 8.0), 0.5, c);
                tri([(cx + 3.6, cy - 4.0), (cx - 2.0, cy), (cx + 3.6, cy + 4.0)]);
            }
            "next" => {
                fill_rr(rt, brush, RectF::new(cx + 2.6, cy - 4.0, 1.6, 8.0), 0.5, c);
                tri([(cx - 3.6, cy - 4.0), (cx + 2.0, cy), (cx - 3.6, cy + 4.0)]);
            }
            "pause" => {
                fill_rr(rt, brush, RectF::new(cx - 3.6, cy - 4.2, 2.5, 8.4), 0.8, c);
                fill_rr(rt, brush, RectF::new(cx + 1.1, cy - 4.2, 2.5, 8.4), 0.8, c);
            }
            _ => {
                tri([(cx - 3.0, cy - 4.4), (cx + 4.2, cy), (cx - 3.0, cy + 4.4)]);
            }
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
            "check" => {
                self.stroke_round(RectF::new(cx - 5.2, cy - 5.2, 10.4, 10.4), 2.6, c, 1.4);
                self.draw_line(cx - 2.6, cy + 0.1, cx - 0.6, cy + 2.2, c, 1.45);
                self.draw_line(cx - 0.6, cy + 2.2, cx + 2.8, cy - 2.0, c, 1.45);
            }
            "chat" => {
                self.stroke_round(RectF::new(cx - 5.6, cy - 4.6, 11.2, 8.2), 2.4, c, 1.4);
                self.draw_line(cx - 2.6, cy + 3.6, cx - 4.2, cy + 5.8, c, 1.4);
                self.draw_line(cx - 4.2, cy + 5.8, cx - 0.6, cy + 3.6, c, 1.4);
                self.draw_line(cx - 2.8, cy - 0.8, cx + 2.8, cy - 0.8, c, 1.2);
            }
            "chart" => {
                self.fill_round(RectF::new(cx - 5.6, cy + 0.2, 2.8, 5.2), 0.9, c);
                self.fill_round(RectF::new(cx - 1.4, cy - 5.4, 2.8, 10.8), 0.9, c);
                self.fill_round(RectF::new(cx + 2.8, cy - 2.2, 2.8, 7.6), 0.9, c);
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
                self.fill_round(RectF::new(cx - 5.2, cy - 5.2, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx + 1.0, cy - 5.2, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx - 5.2, cy + 1.0, 4.2, 4.2), 1.0, c);
                self.fill_round(RectF::new(cx + 1.0, cy + 1.0, 4.2, 4.2), 1.0, c);
            }
        }
    }

    fn draw_card(
        &mut self,
        state: &AppState,
        theme: &Theme,
        item: &ItemConfig,
        rect: RectF,
        idx: usize,
        missing: bool,
        page_accent: D2D1_COLOR_F,
    ) {
        let is_drag_src = state
            .drag_tile
            .as_ref()
            .is_some_and(|d| d.active && d.item_idx == idx);
        let is_hover = !is_drag_src && state.hover == HitTarget::Card(idx);
        let is_pressed = !is_drag_src && state.pressed == HitTarget::Card(idx);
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
        if !theme.is_light {
            // Subtle glossy top glass sheen matching the Dynamic Island finish.
            self.fill_round(
                RectF::new(rect.x + 10.0, rect.y + 1.0, (rect.w - 20.0).max(8.0), 0.9),
                0.45,
                with_alpha(theme.island_highlight, if is_hover || is_selected { 0.55 } else { 0.26 }),
            );
        }
        self.stroke_round(rect, 9.0, border, if is_selected || is_hover { 1.3 } else { 1.0 });

        let icon_box = RectF::new(rect.x + 11.0, rect.y + (rect.h - 36.0) * 0.5, 36.0, 36.0);
        let loaded_bmp = self
            .rt
            .cast::<windows::Win32::Graphics::Direct2D::ID2D1RenderTarget>()
            .ok()
            .and_then(|base_rt| self.icons.get_or_load(&base_rt, item, state.dpi_scale));
        if let Some(bmp) = loaded_bmp {
            self.fill_round(icon_box, 8.0, theme.nav_hover);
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
                with_alpha(accent, if theme.is_light { 0.16 } else { 0.24 })
            };
            self.fill_round(icon_box, 8.0, badge_bg);
            self.stroke_round(icon_box, 8.0, with_alpha(accent, if missing { 0.2 } else { 0.55 }), 1.0);
            let badge_text = if !item.badge.trim().is_empty() {
                item.badge.trim().chars().take(3).collect::<String>()
            } else {
                make_badge(&item.name)
            };
            let text_col = if missing {
                theme.text_muted
            } else {
                theme.text_primary
            };
            self.draw_text(&badge_text, if badge_text.len() >= 3 { &self.fmt_pill } else { &self.fmt_badge }, icon_box, text_col);
        }

        let pill_info = if item.target.starts_with("action:copy:") {
            Some(("CALC", with_alpha(theme.status_ok, 0.22), theme.text_primary))
        } else if item.target.starts_with("action:term:") {
            Some(("CMD", with_alpha(theme.accent, 0.24), theme.text_primary))
        } else if item.target.starts_with("action:web:") {
            Some(("WEB", with_alpha(theme.status_ok, 0.20), theme.text_secondary))
        } else if item.target.starts_with("action:timer:") {
            Some(("TMR", with_alpha(theme.status_warn, 0.24), theme.text_primary))
        } else if item.target.starts_with("action:kill:") {
            Some(("PID", with_alpha(theme.status_crit, 0.24), theme.text_primary))
        } else if item.target.starts_with("action:clip:") {
            Some(("CLIP", with_alpha(accent, 0.22), theme.text_secondary))
        } else if item.target.starts_with("action:shelf:") {
            Some(("FILE", with_alpha(theme.status_share, 0.20), theme.text_secondary))
        } else if item.target.starts_with("action:cfg:") {
            Some(("SET", with_alpha(accent, 0.20), theme.text_secondary))
        } else if item.target.starts_with("action:city:") {
            Some(("CITY", with_alpha(theme.status_share, 0.22), theme.text_primary))
        } else if item.target.starts_with("action:url:") {
            Some(("NEWS", with_alpha(rgb(6, 182, 212), 0.24), theme.text_primary))
        } else if item.target.starts_with("action:rem:") {
            Some(("REM", with_alpha(theme.status_warn, 0.24), theme.text_primary))
        } else if item.target.starts_with("action:session:") {
            Some(("SES", with_alpha(accent, 0.24), theme.text_primary))
        } else if item.target.starts_with("action:media:") {
            Some(("PLAY", with_alpha(theme.status_ok, 0.22), theme.text_primary))
        } else {
            match item.kind {
                ItemKind::Cli => Some(("CLI", with_alpha(accent, 0.24), theme.text_primary)),
                ItemKind::Uwp => Some(("APP", with_alpha(theme.status_share, 0.18), theme.text_secondary)),
                ItemKind::Url => Some(("WEB", with_alpha(theme.status_ok, 0.18), theme.text_secondary)),
                ItemKind::System => Some(("SYS", with_alpha(theme.status_warn, 0.18), theme.text_secondary)),
                ItemKind::App => None,
            }
        };
        let pill_reserve = if let Some((label, pbg, pfg)) = pill_info {
            let pw = if label.len() > 3 { 32.0 } else { 28.0 };
            let pr = RectF::new(rect.right() - pw - 8.0, rect.y + 8.0, pw, 15.0);
            self.fill_round(pr, 4.0, pbg);
            self.draw_text(label, &self.fmt_pill, pr, pfg);
            pw + 4.0
        } else if item.pinned {
            self.fill_round(RectF::new(rect.right() - 14.0, rect.y + 10.0, 5.0, 5.0), 2.5, theme.status_warn);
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

        let (sub, sub_col) = if missing {
            ("Not found".to_string(), theme.text_muted)
        } else if let Some(ref u) = live_usage {
            (u.text.clone(), status_text_color(theme, u.bar_kind))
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
        self.draw_text_tnum(
            &sub,
            &self.fmt_card_sub,
            RectF::new(tx, rect.y + 30.0, sub_tw, 17.0),
            sub_col,
        );

        if let Some(u) = live_usage {
            let bar_x = rect.x + 11.0;
            let bar_w = (rect.w - 22.0).max(20.0);
            let bar_y = rect.bottom() - 5.5;
            self.fill_round(RectF::new(bar_x, bar_y, bar_w, 2.5), 1.25, theme.track_bg);
            if u.bar_frac > 0.005 {
                let fill_w = (bar_w * u.bar_frac).max(4.0);
                self.fill_round(
                    RectF::new(bar_x, bar_y, fill_w, 2.5),
                    1.25,
                    bar_color(theme, u.bar_kind),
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
        now: i64,
    ) {
        let hovered = state.hover == HitTarget::UsageCard(idx);
        let five = acc.five_hour.to_bar(snap.warning_pct, snap.critical_pct, &snap.token_basis, now);
        let week = acc.weekly.to_bar(snap.warning_pct, snap.critical_pct, &snap.token_basis, now);
        let worst = five.bar_kind.max(week.bar_kind);
        let border = if hovered {
            with_alpha(bar_color(theme, worst), 0.80)
        } else if worst == BarKind::Critical {
            with_alpha(bar_color(theme, worst), 0.48)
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
        if !theme.is_light {
            self.fill_round(
                RectF::new(rect.x + 10.0, rect.y + 1.0, (rect.w - 20.0).max(8.0), 0.9),
                0.45,
                with_alpha(theme.island_highlight, if hovered { 0.55 } else { 0.26 }),
            );
        }
        self.stroke_round(rect, 8.0, border, if hovered { 1.3 } else { 1.0 });

        let is_deepai = acc.provider == "deepai";
        let idle = acc.five_hour.total_tokens <= 0.0 && acc.weekly.total_tokens <= 0.0;
        let note_w = if is_deepai || (idle && acc.monthly_tokens > 0.0) { 82.0 } else { 0.0 };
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
        if is_deepai {
            self.draw_text(
                "Daily Theos",
                &self.fmt_card_sub,
                RectF::new(rect.right() - note_w - 10.0, rect.y + 5.0, note_w, 15.0),
                theme.text_muted,
            );
        } else if note_w > 0.0 {
            self.draw_text_tnum(
                &format!("30D {}", fmt_tokens(acc.monthly_tokens)),
                &self.fmt_card_sub,
                RectF::new(rect.right() - note_w - 10.0, rect.y + 5.0, note_w, 15.0),
                theme.text_muted,
            );
        }

        if let Some([g5, g7, c5, c7]) = &acc.split_pools {
            let mid_x = rect.x + rect.w * 0.5;
            self.fill_round(
                RectF::new(mid_x - 0.5, rect.y + 22.0, 1.0, rect.h - 28.0),
                0.5,
                theme.divider,
            );
            let draw_half = |x0: f32, hw: f32, title: &str, w5: &crate::usage::WindowUsage, w7: &crate::usage::WindowUsage| {
                self.draw_text(
                    title,
                    &self.fmt_pill,
                    RectF::new(x0 + hw - 58.0, rect.y + 5.5, 58.0, 13.0),
                    theme.text_muted,
                );
                let val_w = 78.0;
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
                    self.fill_round(track, 2.5, theme.track_bg);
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
                                bar_color(theme, kind),
                            );
                        }
                        let mark = if wu.stale { "~" } else { "" };
                        let pct_str = format!("{mark}{}", fmt_pct(left));
                        let label = match time_until_short_at(wu.reset_at, now) {
                            Some(wait) => format!("{pct_str} · {wait}"),
                            None => pct_str,
                        };
                        (label, status_text_color(theme, kind))
                    } else {
                        ("—".to_string(), theme.text_muted)
                    };
                    self.draw_text_tnum(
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

        let value_w = 152.0;
        let bar_x = rect.x + 38.0;
        let bar_w = (rect.w - 38.0 - value_w - 20.0).max(20.0);
        let rows: [(&str, crate::usage::UsageDisplay, f32); 2] = if is_deepai {
            let s1 = if snap.total_1d > 0.0 { (acc.daily_tokens / snap.total_1d * 100.0).clamp(0.0, 100.0) } else { 0.0 };
            let s30 = if snap.total_30d > 0.0 { (acc.monthly_tokens / snap.total_30d * 100.0).clamp(0.0, 100.0) } else { 0.0 };
            let d1 = crate::usage::UsageDisplay {
                text: if acc.daily_tokens > 0.0 { format!("{} · {} shr", fmt_tokens(acc.daily_tokens), fmt_pct(s1)) } else { "0 tok today".to_string() },
                bar_frac: (s1 / 100.0) as f32,
                bar_kind: BarKind::Share,
            };
            let d30 = crate::usage::UsageDisplay {
                text: if acc.monthly_tokens > 0.0 { format!("{} · {} shr", fmt_tokens(acc.monthly_tokens), fmt_pct(s30)) } else { "0 tok".to_string() },
                bar_frac: (s30 / 100.0) as f32,
                bar_kind: BarKind::Share,
            };
            [("24H", d1, rect.y + 21.5), ("30D", d30, rect.y + 36.0)]
        } else {
            [("5H", five, rect.y + 21.5), ("7D", week, rect.y + 36.0)]
        };
        for (label, bar, y) in &rows {
            self.draw_text(
                label,
                &self.fmt_card_sub,
                RectF::new(rect.x + 12.0, *y, 26.0, 15.0),
                theme.text_muted,
            );
            let track = RectF::new(bar_x, *y + 5.5, bar_w, 5.0);
            self.fill_round(track, 2.5, theme.track_bg);
            if bar.bar_frac > 0.005 {
                self.fill_round(
                    RectF::new(track.x, track.y, (bar_w * bar.bar_frac).max(5.0), track.h),
                    2.5,
                    bar_color(theme, bar.bar_kind),
                );
            }
            self.draw_text_tnum(
                &bar.text,
                &self.fmt_card_sub,
                RectF::new(bar_x + bar_w + 8.0, *y, value_w, 15.0),
                status_text_color(theme, bar.bar_kind),
            );
        }
    }

    fn render_history_analytics(&self, state: &AppState, theme: &Theme, cr: RectF, sy: f32) {
        let shift = |r: RectF| RectF::new(r.x, cr.y + r.y - sy, r.w, r.h);
        let vis = |r: RectF| r.bottom() >= cr.y && r.y <= cr.bottom();
        let accent = rgb(16, 185, 129); // emerald

        // 1. Period selector pills
        for &(days, raw_r) in &state.layout.history_period_rects {
            let r = shift(raw_r);
            if !vis(r) { continue; }
            let sel = state.history_period_days == days;
            let hov = state.hover == HitTarget::HistoryPeriod(days);
            let fill = if sel {
                with_alpha(accent, if theme.is_light { 0.22 } else { 0.26 })
            } else if hov {
                theme.card_hover
            } else {
                theme.card_bg
            };
            self.fill_round(r, 6.0, fill);
            self.stroke_round(r, 6.0, if sel { accent } else if hov { theme.card_border_hover } else { theme.card_border }, if sel { 1.3 } else { 1.0 });
            let lbl = match days {
                7 => "7D",
                30 => "30D",
                90 => "90D",
                365 => "1Y",
                _ => "All",
            };
            self.draw_text(lbl, &self.fmt_btn, r, if sel || hov { theme.text_primary } else { theme.text_secondary });
        }

        let Some(a) = &state.analytics else {
            let k0 = shift(state.layout.history_kpi_rects[0]);
            if vis(k0) {
                self.draw_text("No archive data yet — click Archive Now below.", &self.fmt_card_sub, RectF::new(k0.x, k0.y, cr.w - 36.0, 24.0), theme.text_muted);
            }
            return;
        };

        // 2. 4 KPI cards
        let avg_u = a
            .avg_unused_pct
            .map(|v| format!("avg {v:.0}% unused"))
            .unwrap_or_else(|| "collecting baseline".to_string());
        let size_s = if a.archive_mb >= 1024.0 {
            format!("{:.2} GB", a.archive_mb / 1024.0)
        } else if a.archive_mb > 0.0 {
            format!("{:.0} MB", a.archive_mb)
        } else {
            "—".to_string()
        };
        let keep_s = format!("Keep: {}", crate::archive::fmt_retention_label(state.config.archive.retention_days));
        let kpis = [
            ("TOTAL TOKENS", fmt_tokens(a.total_tokens), format!("{} active", fmt_tokens(a.active_tokens)), accent),
            ("CHATS / SESSIONS", format!("{}", a.total_chats), format!("{} active days", a.active_days), rgb(56, 189, 248)),
            ("QUOTA SNAPSHOTS", format!("{}", a.quota_snapshots), avg_u, rgb(245, 158, 11)),
            ("ARCHIVE SIZE", size_s, keep_s, rgb(167, 139, 250)),
        ];
        for (i, (lbl, val, sub, col)) in kpis.iter().enumerate() {
            let r = shift(state.layout.history_kpi_rects[i]);
            if !vis(r) { continue; }
            self.fill_round(r, 8.0, theme.card_bg);
            self.stroke_round(r, 8.0, theme.card_border, 1.0);
            self.fill_round(RectF::new(r.x + 10.0, r.y + 1.0, (r.w - 20.0).max(8.0), 1.4), 0.7, with_alpha(*col, 0.75));
            self.draw_text(lbl, &self.fmt_footer, RectF::new(r.x + 10.0, r.y + 5.0, r.w - 20.0, 14.0), theme.text_muted);
            self.draw_text_tnum(val, &self.fmt_card_title, RectF::new(r.x + 10.0, r.y + 19.0, r.w - 20.0, 22.0), theme.text_primary);
            self.draw_text_tnum(sub, &self.fmt_card_sub, RectF::new(r.x + 10.0, r.y + 39.0, r.w - 20.0, 16.0), theme.text_secondary);
        }

        // 3. Daily Token Burn vertical bar chart
        if let Some(raw_dr) = state.layout.history_daily_rect {
            let dr = shift(raw_dr);
            if vis(dr) {
                self.fill_round(dr, 8.0, theme.card_bg);
                self.stroke_round(dr, 8.0, theme.card_border, 1.0);
                let hov_day = match state.hover {
                    HitTarget::HistoryDay(i) => a.days.get(i),
                    _ => None,
                };
                let right_txt = if let Some(d) = hov_day {
                    format!("{}  ·  {} total  ·  {} active  ·  {} chats", d.date, fmt_tokens(d.total_tokens), fmt_tokens(d.active_tokens), d.chats)
                } else {
                    let peak = a.days.iter().map(|d| d.total_tokens).fold(0.0, f64::max);
                    format!("Peak: {}  ·  {} days shown", fmt_tokens(peak), a.days.len())
                };
                self.draw_text("DAILY TOKEN BURN", &self.fmt_footer, RectF::new(dr.x + 12.0, dr.y + 7.0, 160.0, 16.0), theme.text_muted);
                self.draw_text_tnum(&right_txt, &self.fmt_footer, RectF::new(dr.x + 180.0, dr.y + 7.0, dr.w - 194.0, 16.0), if hov_day.is_some() { theme.text_primary } else { theme.text_secondary });

                let peak = a.days.iter().map(|d| d.total_tokens).fold(1.0, f64::max);
                for &(i, raw_br) in &state.layout.history_daily_bars {
                    let Some(d) = a.days.get(i) else { continue };
                    let br = shift(raw_br);
                    let is_hov = state.hover == HitTarget::HistoryDay(i);
                    let frac = (d.total_tokens / peak).clamp(0.04, 1.0) as f32;
                    let bh = (br.h * frac).max(3.0);
                    let by = br.bottom() - bh;
                    let col = if is_hov { rgb(56, 189, 248) } else { with_alpha(accent, if theme.is_light { 0.85 } else { 0.78 }) };
                    self.fill_round(RectF::new(br.x, br.y, br.w, br.h), 3.0, with_alpha(theme.text_muted, 0.06));
                    self.fill_round(RectF::new(br.x, by, br.w, bh), 3.0, col);
                }
                if let (Some(first), Some(last)) = (a.days.first(), a.days.last()) {
                    self.draw_text_tnum(&first.date, &self.fmt_footer, RectF::new(dr.x + 12.0, dr.bottom() - 18.0, 100.0, 14.0), theme.text_muted);
                    self.draw_text_tnum(&last.date, &self.fmt_footer, RectF::new(dr.right() - 88.0, dr.bottom() - 18.0, 78.0, 14.0), theme.text_muted);
                }
            }
        }

        // 4. Peak Local Hours (24 bars)
        if let Some(raw_hr) = state.layout.history_hours_rect {
            let hr = shift(raw_hr);
            if vis(hr) {
                self.fill_round(hr, 8.0, theme.card_bg);
                self.stroke_round(hr, 8.0, theme.card_border, 1.0);
                let hov_h = match state.hover {
                    HitTarget::HistoryHour(h) if h < 24 => Some(h),
                    _ => None,
                };
                let title = if let Some(h) = hov_h {
                    format!("{h:02}:00  ·  {}", fmt_tokens(a.hours[h]))
                } else {
                    "PEAK LOCAL HOURS (00–23)".to_string()
                };
                self.draw_text_tnum(&title, &self.fmt_footer, RectF::new(hr.x + 12.0, hr.y + 7.0, hr.w - 24.0, 16.0), if hov_h.is_some() { theme.text_primary } else { theme.text_muted });
                let peak = a.hours.iter().copied().fold(1.0, f64::max);
                for &(h, raw_br) in &state.layout.history_hour_bars {
                    let br = shift(raw_br);
                    let is_hov = hov_h == Some(h);
                    let val = a.hours[h];
                    let bw = (br.w - 2.0).max(3.0);
                    let bx = br.x + 1.0;
                    if val > 0.0 {
                        let bh = (br.h * (val / peak).clamp(0.05, 1.0) as f32).max(3.0);
                        let col = if is_hov { rgb(245, 158, 11) } else { with_alpha(rgb(56, 189, 248), if val >= peak * 0.7 { 0.92 } else { 0.58 }) };
                        self.fill_round(RectF::new(bx, br.bottom() - bh, bw, bh), 2.5, col);
                    } else {
                        self.fill_round(RectF::new(bx, br.bottom() - 2.0, bw, 2.0), 1.0, with_alpha(theme.text_muted, 0.2));
                    }
                }
                self.draw_text_tnum("00", &self.fmt_footer, RectF::new(hr.x + 12.0, hr.bottom() - 18.0, 28.0, 14.0), theme.text_muted);
                self.draw_text_tnum("12", &self.fmt_footer, RectF::new(hr.x + hr.w * 0.5 - 10.0, hr.bottom() - 18.0, 28.0, 14.0), theme.text_muted);
                self.draw_text_tnum("23", &self.fmt_footer, RectF::new(hr.right() - 28.0, hr.bottom() - 18.0, 22.0, 14.0), theme.text_muted);
            }
        }

        // 5. Usage by Account
        if let Some(raw_ar) = state.layout.history_accounts_rect {
            let ar = shift(raw_ar);
            if vis(ar) {
                self.fill_round(ar, 8.0, theme.card_bg);
                self.stroke_round(ar, 8.0, theme.card_border, 1.0);
                self.draw_text("USAGE BY ACCOUNT", &self.fmt_footer, RectF::new(ar.x + 12.0, ar.y + 7.0, ar.w - 24.0, 16.0), theme.text_muted);
                let max_t = a.accounts.first().map(|x| x.total_tokens).unwrap_or(1.0).max(1.0);
                for (i, acc) in a.accounts.iter().take(6).enumerate() {
                    let ry = ar.y + 27.0 + (i as f32) * 20.5;
                    let col = match acc.provider.as_str() {
                        "claude" => rgb(217, 119, 87),
                        "codex" => rgb(16, 163, 127),
                        "antigravity" => rgb(124, 92, 255),
                        "deepai" => rgb(6, 182, 212),
                        _ => rgb(148, 163, 184),
                    };
                    let lbl_w = 104.0;
                    let val_w = 78.0;
                    let bar_x = ar.x + 12.0 + lbl_w;
                    let bar_w = (ar.w - 24.0 - lbl_w - val_w).max(40.0);
                    self.draw_text(&acc.account, &self.fmt_footer, RectF::new(ar.x + 12.0, ry, lbl_w - 4.0, 16.0), theme.text_primary);
                    self.fill_round(RectF::new(bar_x, ry + 5.0, bar_w, 6.0), 3.0, with_alpha(theme.text_muted, 0.16));
                    let fill_w = (bar_w * (acc.total_tokens / max_t).clamp(0.03, 1.0) as f32).max(4.0);
                    self.fill_round(RectF::new(bar_x, ry + 5.0, fill_w, 6.0), 3.0, col);
                    self.draw_text_tnum(
                        &format!("{} · {}", fmt_tokens(acc.total_tokens), acc.chats),
                        &self.fmt_footer,
                        RectF::new(bar_x + bar_w + 6.0, ry, val_w, 16.0),
                        theme.text_secondary,
                    );
                }
            }
        }

        // 6. Top Workspaces
        if let Some(raw_wr) = state.layout.history_workspaces_rect {
            let wr = shift(raw_wr);
            if vis(wr) {
                self.fill_round(wr, 8.0, theme.card_bg);
                self.stroke_round(wr, 8.0, theme.card_border, 1.0);
                self.draw_text("TOP WORKSPACES", &self.fmt_footer, RectF::new(wr.x + 12.0, wr.y + 7.0, wr.w - 24.0, 16.0), theme.text_muted);
                let max_t = a.workspaces.first().map(|x| x.total_tokens).unwrap_or(1.0).max(1.0);
                for (i, ws) in a.workspaces.iter().take(5).enumerate() {
                    let ry = wr.y + 27.0 + (i as f32) * 22.0;
                    let lbl_w = 128.0;
                    let val_w = 64.0;
                    let bar_x = wr.x + 12.0 + lbl_w;
                    let bar_w = (wr.w - 24.0 - lbl_w - val_w).max(36.0);
                    self.draw_text(&ws.name, &self.fmt_footer, RectF::new(wr.x + 12.0, ry, lbl_w - 6.0, 16.0), theme.text_primary);
                    self.fill_round(RectF::new(bar_x, ry + 5.0, bar_w, 6.0), 3.0, with_alpha(theme.text_muted, 0.16));
                    let fill_w = (bar_w * (ws.total_tokens / max_t).clamp(0.03, 1.0) as f32).max(4.0);
                    self.fill_round(RectF::new(bar_x, ry + 5.0, fill_w, 6.0), 3.0, rgb(167, 139, 250));
                    self.draw_text_tnum(&fmt_tokens(ws.total_tokens), &self.fmt_footer, RectF::new(bar_x + bar_w + 6.0, ry, val_w, 16.0), theme.text_secondary);
                }
            }
        }

        // 7. Quota Reset History
        if let Some(raw_qr) = state.layout.history_resets_rect {
            let qr = shift(raw_qr);
            if vis(qr) {
                self.fill_round(qr, 8.0, theme.card_bg);
                self.stroke_round(qr, 8.0, theme.card_border, 1.0);
                self.draw_text("QUOTA RESET HISTORY", &self.fmt_footer, RectF::new(qr.x + 12.0, qr.y + 7.0, qr.w - 24.0, 16.0), theme.text_muted);
                if a.resets.is_empty() {
                    self.draw_text(
                        &format!("Collecting baseline ({} snapshots saved).\nReset waste appears after the next reset.", a.quota_snapshots),
                        &self.fmt_card_sub,
                        RectF::new(qr.x + 12.0, qr.y + 38.0, qr.w - 24.0, 56.0),
                        theme.text_secondary,
                    );
                } else {
                    for (i, ev) in a.resets.iter().take(5).enumerate() {
                        let ry = qr.y + 27.0 + (i as f32) * 22.0;
                        let pool = if ev.pool.is_empty() { String::new() } else { format!(" {}", ev.pool) };
                        let left_s = format!("{} {}{}", ev.account, ev.window.to_ascii_uppercase(), pool);
                        let date_s = ev.local_iso.get(..10).unwrap_or(&ev.local_iso);
                        let col = if ev.unused_pct >= 30.0 { rgb(245, 158, 11) } else { accent };
                        self.draw_text(&left_s, &self.fmt_footer, RectF::new(qr.x + 12.0, ry, qr.w - 134.0, 16.0), theme.text_primary);
                        self.draw_text_tnum(
                            &format!("{date_s} · {:.0}% left", ev.unused_pct),
                            &self.fmt_footer,
                            RectF::new(qr.right() - 122.0, ry, 112.0, 16.0),
                            col,
                        );
                    }
                }
            }
        }
    }

    fn draw_session_card(
        &self,
        state: &AppState,
        theme: &Theme,
        sess: &AgentSession,
        rect: RectF,
        idx: usize,
    ) {
        let hovered = state.hover == HitTarget::SessionCard(idx);
        let accent_hex = match sess.provider.as_str() {
            "claude" => "#D97757",
            "codex" => "#10A37F",
            "antigravity" => "#7C5CFF",
            "deepai" => "#06B6D4",
            "opencode" => "#60A5FA",
            _ => "#94A3B8",
        };
        let accent = parse_hex_color(accent_hex, theme.accent);
        self.fill_round(
            rect,
            8.0,
            if hovered {
                theme.card_hover
            } else {
                theme.card_bg
            },
        );
        if !theme.is_light {
            self.fill_round(
                RectF::new(rect.x + 10.0, rect.y + 1.0, (rect.w - 20.0).max(8.0), 0.9),
                0.45,
                with_alpha(theme.island_highlight, if hovered { 0.55 } else { 0.24 }),
            );
        }
        self.stroke_round(
            rect,
            8.0,
            if hovered {
                with_alpha(accent, 0.78)
            } else {
                theme.card_border
            },
            if hovered { 1.25 } else { 1.0 },
        );
        let badge = session_badge(&sess.provider, &sess.agent_label);
        let pill_w = 28.0;
        let pill = RectF::new(rect.right() - pill_w - 9.0, rect.y + 7.5, pill_w, 16.0);
        self.fill_round(pill, 4.5, with_alpha(accent, if theme.is_light { 0.16 } else { 0.24 }));
        self.draw_text(&badge, &self.fmt_pill, pill, if theme.is_light { accent } else { theme.text_primary });

        self.fill_round(RectF::new(rect.x + 6.0, rect.y + 10.0, 2.5, rect.h - 20.0), 1.25, accent);
        let tx = rect.x + 15.0;
        let title_w = (pill.x - tx - 8.0).max(40.0);
        self.draw_text(&sess.title, &self.fmt_card_title, RectF::new(tx, rect.y + 4.5, title_w, 19.0), theme.text_primary);

        let mut meta = vec![sess.agent_label.clone()];
        if !sess.workspace.is_empty() && !sess.workspace.eq_ignore_ascii_case(&sess.title) {
            meta.push(sess.workspace.clone());
        }
        if let Some(age) = fmt_age(sess.updated_at) {
            meta.push(age);
        }
        self.draw_text_tnum(
            &meta.join(" · "),
            &self.fmt_card_sub,
            RectF::new(tx, rect.y + 23.0, (rect.right() - tx - 10.0).max(40.0), 16.0),
            theme.text_secondary,
        );
    }

    pub fn render_panel(&mut self, hdc: HDC, px_w: i32, px_h: i32, state: &AppState) {
        if !self.ensure_surface(px_w, px_h) {
            return;
        }
        let scale = state.dpi_scale.max(0.5);
        let theme = Theme::from_name(&state.config.general.theme);
        let now = unix_now();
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

        self.fill_rect(RectF::new(0.0, 0.0, SIDEBAR_W, h - FOOTER_H), theme.sidebar_bg);
        self.fill_rect(RectF::new(0.0, 0.0, w, HEADER_H), theme.header_bg);
        self.fill_rect(RectF::new(0.0, h - FOOTER_H, w, FOOTER_H), theme.footer_bg);

        if !theme.is_light {
            // Crisp top specular glass highlight across the panel header matching the Island.
            self.fill_round(
                RectF::new(16.0, 0.9, (w - 32.0).max(40.0), 1.0),
                0.5,
                with_alpha(theme.island_highlight, 0.58),
            );
        }

        self.draw_line(0.0, HEADER_H, w, HEADER_H, theme.divider, 1.0);
        self.draw_line(SIDEBAR_W, HEADER_H, SIDEBAR_W, h - FOOTER_H, theme.divider, 1.0);
        self.draw_line(0.0, h - FOOTER_H, w, h - FOOTER_H, theme.divider, 1.0);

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

        let sr = state.layout.search_rect;
        self.fill_round(sr, 8.0, theme.search_bg);
        let search_border = if !state.search_query.is_empty() || state.hover == HitTarget::SearchBox {
            with_alpha(active_page_accent, 0.72)
        } else {
            theme.search_border
        };
        self.stroke_round(sr, 8.0, search_border, 1.2);
        let mx = sr.x + 16.0;
        let my = sr.y + sr.h * 0.5 - 1.0;
        self.stroke_round(RectF::new(mx - 5.0, my - 5.0, 10.0, 10.0), 5.0, theme.text_muted, 1.4);
        self.draw_line(mx + 3.6, my + 3.6, mx + 7.2, my + 7.2, theme.text_muted, 1.5);

        let text_rect = RectF::new(sr.x + 32.0, sr.y, sr.w - 64.0, sr.h);
        if state.search_query.is_empty() {
            self.draw_text(
                "Search apps, or = math · > cmd · t 25m · city · kill",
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

        // Optional live Clock & Weather pills in the panel header
        if let Some(cr) = state.layout.clock_pill_rect {
            let hov = state.hover == HitTarget::ClockPill;
            self.fill_round(cr, 8.0, if hov { theme.card_hover } else { theme.search_bg });
            self.stroke_round(cr, 8.0, if hov { theme.card_border_hover } else { theme.card_border }, 1.0);
            let (time_s, _) = local_clock_strings(state.config.general.clock_24h, state.config.general.clock_show_seconds);
            self.draw_text_tnum(&time_s, &self.fmt_btn, cr, theme.text_primary);
        }
        if let Some(wr) = state.layout.weather_pill_rect {
            let hov = state.hover == HitTarget::WeatherPill;
            let pill_bg = if hov { theme.card_hover } else { theme.search_bg };
            self.fill_round(wr, 8.0, pill_bg);
            self.stroke_round(wr, 8.0, if hov { theme.card_border_hover } else { theme.card_border }, 1.0);
            if let Some(w) = state.weather.as_ref().filter(|w| w.has_temp()) {
                self.draw_weather_icon(&self.rt, &self.brush, w.icon(), wr.x + 17.0, wr.y + wr.h * 0.5, pill_bg);
                self.draw_text_tnum(
                    &w.temp_short(),
                    &self.fmt_btn,
                    RectF::new(wr.x + 28.0, wr.y, wr.w - 34.0, wr.h),
                    theme.text_primary,
                );
            } else {
                let lbl = if state.weather_loading {
                    "…"
                } else if let Some(w) = state.weather.as_ref().filter(|w| !w.error.is_empty()) {
                    if w.error.to_ascii_lowercase().contains("not found") {
                        "No city"
                    } else if state.config.general.weather_city.trim().is_empty()
                        && state.config.general.weather_lat == 0.0
                        && state.config.general.weather_lon == 0.0
                    {
                        "Set city"
                    } else {
                        "Offline"
                    }
                } else if !state.config.general.weather_city.trim().is_empty()
                    || state.config.general.weather_lat != 0.0
                    || state.config.general.weather_lon != 0.0
                {
                    "Weather"
                } else {
                    "Set city"
                };
                self.draw_text(lbl, &self.fmt_pill, wr, theme.text_muted);
            }
        }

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
                theme.text_crit
            } else if hovered {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            let cx = r.x + r.w * 0.5;
            let cy = r.y + r.h * 0.5;
            match btn {
                HeaderButton::Config => {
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

        // Clipped scrollable sidebar navigation rail (prevents overflow with 12+ pages).
        let sbr = state.layout.sidebar_rect;
        unsafe {
            self.rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: sbr.x,
                    top: sbr.y,
                    right: sbr.right(),
                    bottom: sbr.bottom(),
                },
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }
        let searching = !state.search_query.trim().is_empty();
        let ssy = state.sidebar_scroll_y;
        for nav in &state.layout.nav_items {
            let nr = RectF::new(nav.rect.x, nav.rect.y - ssy, nav.rect.w, nav.rect.h);
            if nr.bottom() < sbr.y || nr.y > sbr.bottom() {
                continue;
            }
            let page = &state.pages[nav.page_idx];
            let active = !searching && state.active_page == nav.page_idx;
            let hovered = state.hover == HitTarget::Nav(nav.page_idx);
            let is_drop_nav = state
                .drag_tile
                .as_ref()
                .is_some_and(|d| d.active && d.target_nav == Some(nav.page_idx));
            let p_accent = parse_hex_color(&page.accent, theme.accent);

            if is_drop_nav {
                self.fill_round(nr, 8.0, with_alpha(p_accent, if theme.is_light { 0.22 } else { 0.28 }));
                self.stroke_round(nr, 8.0, p_accent, 1.5);
            } else if active {
                self.fill_round(nr, 8.0, with_alpha(p_accent, if theme.is_light { 0.14 } else { 0.16 }));
                self.fill_round(
                    RectF::new(nr.x + 2.0, nr.y + 7.0, 3.0, (nr.h - 14.0).max(8.0)),
                    1.5,
                    p_accent,
                );
            } else if hovered {
                self.fill_round(nr, 8.0, theme.nav_hover);
            }

            let icon_col = if active {
                p_accent
            } else if hovered {
                theme.text_primary
            } else {
                theme.text_secondary
            };
            self.draw_nav_icon(&page.icon, nr.x + 20.0, nr.y + nr.h * 0.5, icon_col);
            self.draw_text(
                &page.title,
                &self.fmt_nav,
                RectF::new(nr.x + 36.0, nr.y, nr.w - 44.0, nr.h),
                if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                },
            );
        }
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        if state.layout.sidebar_max_scroll > 1.0 {
            let track = RectF::new(sbr.right() - 5.0, sbr.y + 6.0, 3.0, sbr.h - 12.0);
            self.fill_round(track, 1.5, theme.scroll_track);
            let ratio = (sbr.h / state.layout.sidebar_total_h).clamp(0.15, 1.0);
            let thumb_h = (track.h * ratio).max(24.0);
            let frac = (state.sidebar_scroll_y / state.layout.sidebar_max_scroll).clamp(0.0, 1.0);
            let thumb_y = track.y + frac * (track.h - thumb_h);
            self.fill_round(RectF::new(track.x, thumb_y, track.w, thumb_h), 1.5, theme.scroll_thumb);
        }

        // Scrollable main content area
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

        if state.displayed_items.is_empty()
            && state.layout.usage_cards.is_empty()
            && state.layout.session_cards.is_empty()
        {
            let msg = if searching {
                "No matching apps or commands found."
            } else if state.active_page == 0 {
                "No pinned items yet. Right-click any tile and choose Pin."
            } else if state.pages.get(state.active_page).is_some_and(|p| p.id == "__sessions__") {
                "No AI agent sessions recorded today yet."
            } else {
                "No items in this page yet."
            };
            self.draw_text(msg, &self.fmt_empty, cr, theme.text_muted);
        } else {
            let sy = state.scroll_y;
            if let Some((ref text, br)) = state.layout.page_banner {
                let draw_br = RectF::new(br.x, cr.y + br.y - sy, br.w, br.h);
                if draw_br.bottom() >= cr.y && draw_br.y <= cr.bottom() {
                    let banner_col = if let Some(snap) = &state.usage {
                        let page_id = state.pages.get(state.active_page).map(|p| p.id.as_str()).unwrap_or("");
                        let is_ai = page_id == "tools" || page_id == "tokengauge";
                        if is_ai && snap.online && snap.critical_count > 0 {
                            theme.status_crit
                        } else if is_ai && snap.online && snap.warning_count > 0 {
                            theme.status_warn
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
                    let text_right_pad = if state.layout.matrix_toggle_rect.is_some() {
                        110.0
                    } else {
                        26.0
                    };
                    self.draw_text_tnum(
                        text,
                        &self.fmt_card_sub,
                        RectF::new(draw_br.x + 18.0, draw_br.y, (draw_br.w - text_right_pad).max(60.0), draw_br.h),
                        theme.text_secondary,
                    );
                    if let Some(tr) = state.layout.matrix_toggle_rect {
                        let dtr = RectF::new(tr.x, cr.y + tr.y - sy, tr.w, tr.h);
                        let hov = state.hover == HitTarget::MatrixToggle;
                        let is_m = state.layout.matrix_active;
                        self.fill_round(
                            dtr,
                            5.0,
                            if is_m {
                                with_alpha(active_page_accent, if hov { 0.34 } else { 0.24 })
                            } else if hov {
                                theme.card_hover
                            } else {
                                with_alpha(theme.card_bg, 0.72)
                            },
                        );
                        self.stroke_round(
                            dtr,
                            5.0,
                            if is_m {
                                with_alpha(active_page_accent, 0.80)
                            } else if hov {
                                theme.card_border_hover
                            } else {
                                theme.card_border
                            },
                            1.0,
                        );
                        self.draw_text(
                            if is_m { "⊞ Matrix" } else { "≡ Flow" },
                            &self.fmt_btn,
                            dtr,
                            if is_m || hov {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            },
                        );
                    }
                }
            }
            if let (Some(sr), Some(snap)) = (state.layout.usage_fleet_strip, state.usage.as_ref()) {
                let draw_sr = RectF::new(sr.x, cr.y + sr.y - sy, sr.w, sr.h);
                if draw_sr.bottom() >= cr.y && draw_sr.y <= cr.bottom() {
                    self.fill_round(draw_sr, 7.0, theme.nav_hover);
                    self.stroke_round(draw_sr, 7.0, theme.card_border, 1.0);
                    let mut strip_text = format!(
                        "1H: {}  ·  5H: {}  ·  1D: {}  ·  7D: {}  ·  30D: {}  ·  {}",
                        fmt_tokens(snap.total_1h),
                        fmt_tokens(snap.total_5h),
                        fmt_tokens(snap.total_1d),
                        fmt_tokens(snap.total_7d),
                        fmt_tokens(snap.total_30d),
                        snap.token_basis.to_ascii_uppercase(),
                    );
                    if snap.from_cache_only {
                        strip_text.push_str("  ·  CACHED");
                    } else if let Some(age) = fmt_age(snap.captured_at) {
                        strip_text.push_str(&format!("  ·  {age}"));
                    }
                    if snap.critical_count > 0 {
                        strip_text.push_str(&format!("  ·  {} CRITICAL", snap.critical_count));
                    } else if snap.warning_count > 0 {
                        strip_text.push_str(&format!("  ·  {} WARNING", snap.warning_count));
                    }
                    self.draw_text_tnum(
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
                        self.draw_usage_card(state, &theme, snap, acc, draw_r, uidx, now);
                    }
                }
                for &(sidx, srect) in &state.layout.session_cards {
                    let draw_r = RectF::new(srect.x, cr.y + srect.y - sy, srect.w, srect.h);
                    if draw_r.bottom() < cr.y || draw_r.y > cr.bottom() {
                        continue;
                    }
                    if let Some(sess) = snap.today_sessions.get(sidx) {
                        self.draw_session_card(state, &theme, sess, draw_r, sidx);
                    }
                }
            }
            if state.layout.history_active {
                self.render_history_analytics(state, &theme, cr, sy);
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

            // Framed empty slots in Matrix Grid mode.
            if state.layout.matrix_active {
                let drag_slot = state
                    .drag_tile
                    .as_ref()
                    .filter(|d| d.active && d.target_nav.is_none())
                    .and_then(|d| d.target_slot);
                for slot in &state.layout.matrix_slots {
                    if slot.occupied.is_some() {
                        continue;
                    }
                    let sr = RectF::new(slot.rect.x, cr.y + slot.rect.y - sy, slot.rect.w, slot.rect.h);
                    if sr.bottom() < cr.y || sr.y > cr.bottom() {
                        continue;
                    }
                    let is_drop = drag_slot == Some((slot.row, slot.col));
                    if is_drop {
                        self.fill_round(sr, 9.0, with_alpha(theme.accent, if theme.is_light { 0.14 } else { 0.20 }));
                        self.stroke_round(sr, 9.0, theme.accent, 1.7);
                        self.draw_text("Drop here", &self.fmt_card_sub, sr, theme.text_primary);
                    } else {
                        self.fill_round(sr, 9.0, with_alpha(theme.card_bg, if theme.is_light { 0.35 } else { 0.24 }));
                        self.stroke_round(sr, 9.0, with_alpha(theme.card_border, if theme.is_light { 0.72 } else { 0.62 }), 1.0);
                        // Subtle corner frame ticks + center crosshair mark.
                        let tick = with_alpha(theme.text_muted, if theme.is_light { 0.28 } else { 0.26 });
                        let cx = sr.x + sr.w * 0.5;
                        let cy = sr.y + sr.h * 0.5;
                        self.fill_round(RectF::new(cx - 5.0, cy - 0.6, 10.0, 1.2), 0.6, tick);
                        self.fill_round(RectF::new(cx - 0.6, cy - 5.0, 1.2, 10.0), 0.6, tick);
                    }
                }
            }

            // Iterate by index to avoid cloning `state.layout.cards` on every repaint.
            for ci in 0..state.layout.cards.len() {
                let cl = &state.layout.cards[ci];
                let draw_r = RectF::new(cl.rect.x, cr.y + cl.rect.y - sy, cl.rect.w, cl.rect.h);
                if draw_r.bottom() < cr.y || draw_r.y > cr.bottom() {
                    continue;
                }
                let item = &state.displayed_items[cl.item_idx];
                let missing = state.displayed_missing.get(cl.item_idx).copied().unwrap_or(false);
                self.draw_card(state, &theme, item, draw_r, cl.item_idx, missing, card_accent);
                if let Some(d) = &state.drag_tile {
                    if d.active && d.item_idx == cl.item_idx {
                        self.fill_round(draw_r, 9.0, with_alpha(theme.bg, 0.58));
                        self.stroke_round(draw_r, 9.0, with_alpha(card_accent, 0.55), 1.2);
                    } else if d.active && d.target_nav.is_none() && d.target_card == Some(cl.item_idx) {
                        if state.layout.matrix_active {
                            self.fill_round(draw_r, 9.0, with_alpha(theme.accent, 0.12));
                            self.stroke_round(draw_r, 9.0, theme.accent, 1.8);
                        } else {
                            let bar_x = if d.target_after {
                                draw_r.right() + 3.25
                            } else {
                                draw_r.x - 6.75
                            };
                            let bar = RectF::new(bar_x, draw_r.y + 4.0, 3.5, (draw_r.h - 8.0).max(16.0));
                            self.fill_round(bar, 1.75, theme.accent);
                        }
                    }
                }
            }
        }

        unsafe {
            self.rt.PopAxisAlignedClip();
        }

        if let Some(d) = &state.drag_tile {
            if d.active {
                if let Some(item) = state.displayed_items.get(d.item_idx) {
                    let accent = if !item.accent.trim().is_empty() {
                        parse_hex_color(&item.accent, active_page_accent)
                    } else {
                        active_page_accent
                    };
                    let label = if let Some(ni) = d.target_nav {
                        if let Some(tp) = state.pages.get(ni) {
                            format!("{}  →  {}", item.name, tp.title)
                        } else {
                            item.name.clone()
                        }
                    } else if let Some(ti) = d.target_card.filter(|_| state.layout.matrix_active) {
                        if let Some(other) = state.displayed_items.get(ti) {
                            format!("{}  ⇄  {}", item.name, other.name)
                        } else {
                            item.name.clone()
                        }
                    } else if let Some((r, c)) = d.target_slot.filter(|_| state.layout.matrix_active) {
                        format!("{}  →  R{}·C{}", item.name, r + 1, c + 1)
                    } else {
                        item.name.clone()
                    };
                    let pw = (label.chars().count() as f32 * 7.4 + 34.0).clamp(112.0, 260.0);
                    let ph = 32.0;
                    let gx = (d.cur_x + 12.0).clamp(6.0, (w - pw - 6.0).max(6.0));
                    let gy = (d.cur_y - 16.0).clamp(6.0, (h - ph - 6.0).max(6.0));
                    let pill = RectF::new(gx, gy, pw, ph);
                    self.fill_round(pill, 9.0, with_alpha(theme.card_hover, 0.96));
                    self.stroke_round(pill, 9.0, accent, 1.4);
                    self.fill_round(RectF::new(gx + 10.0, gy + 11.0, 10.0, 10.0), 5.0, accent);
                    self.draw_text(
                        &label,
                        &self.fmt_nav,
                        RectF::new(gx + 26.0, gy, pw - 34.0, ph),
                        theme.text_primary,
                    );
                }
            }
        }

        if state.layout.max_scroll > 1.0 {
            let track = RectF::new(cr.right() - 8.0, cr.y + 8.0, 4.0, cr.h - 16.0);
            self.fill_round(track, 2.0, theme.scroll_track);
            let ratio = (cr.h / state.layout.total_content_h).clamp(0.12, 1.0);
            let thumb_h = (track.h * ratio).max(28.0);
            let frac = (state.scroll_y / state.layout.max_scroll).clamp(0.0, 1.0);
            let thumb_y = track.y + frac * (track.h - thumb_h);
            self.fill_round(RectF::new(track.x, thumb_y, track.w, thumb_h), 2.0, theme.scroll_thumb);
        }

        let status = if let Some(err) = &state.status_error {
            err.clone()
        } else {
            let hk = if state.active_hotkey_label.is_empty() {
                "Tray"
            } else {
                &state.active_hotkey_label
            };
            let timer_bit = if state.timer.is_active() {
                format!("  ·  Timer {}", state.timer.format_mmss())
            } else {
                String::new()
            };
            format!(
                "{hk}  ·  {} pages  ·  {} apps  ·  {}{timer_bit}",
                state.pages.len(),
                state.total_apps_count(),
                state.edge_label(),
            )
        };
        self.draw_text_tnum(
            &status,
            &self.fmt_footer,
            RectF::new(16.0, h - FOOTER_H, (w - 330.0).max(120.0), FOOTER_H),
            if state.status_error.is_some() {
                theme.text_crit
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
                FooterButton::Settings => "Windows",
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

        let (bar_x, cx) = match state.config.general.edge_button {
            EdgePosition::Left => (0.0, 2.5 + (lw - 2.5) * 0.5),
            _ => (lw - 2.5, (lw - 2.5) * 0.5),
        };
        let bar_col = if state.edge_hovered || state.panel_visible {
            theme.accent
        } else {
            theme.edge_border
        };
        self.fill_round(RectF::new(bar_x, 14.0, 2.5, (lh - 28.0).max(16.0)), 1.25, bar_col);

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
        self.fill_round(RectF::new(cx - 1.3, cy + 4.5, 2.6, 2.6), 1.3, with_alpha(dot_col, 0.55));
        self.fill_round(RectF::new(cx - 1.3, cy + 9.8, 2.6, 2.6), 1.3, with_alpha(dot_col, 0.4));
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
            // Grayscale AA prevents ClearType alpha-fringing on transparent layered windows.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&rgb(255, 255, 255), None).ok()?;
            self.island_rt = Some((rt.clone(), brush.clone()));
            Some((rt, brush))
        }
    }

    /// Single persistent max-size DIB surface for the morphing Island (eliminates per-frame DIB reallocations).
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

    fn measure_w(&self, text: &str, fmt: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return 0.0;
        }
        unsafe {
            let Ok(layout) = self
                .dwrite_factory
                .CreateTextLayout(&wide, fmt, 20_000.0, 24.0)
            else {
                return (text.chars().count() as f32) * 6.0;
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                m.widthIncludingTrailingWhitespace.max(m.width)
            } else {
                (text.chars().count() as f32) * 6.0
            }
        }
    }

    /// Lazily builds and caches the pixel-measured horizontal news marquee tape.
    fn ensure_ticker(&mut self, fetched_at: i64, items: &[NewsItem]) {
        let key = fetched_at.wrapping_mul(31).wrapping_add(items.len() as i64);
        if self.ticker_cache_key == key && !self.ticker_joined.is_empty() {
            return;
        }
        const SEP: &str = "     ·     ";
        let sep_w = self.measure_w(SEP, &self.fmt_card_sub);
        let mut joined = String::new();
        let mut spans = Vec::with_capacity(items.len());
        let mut x = 0.0f32;
        for (idx, it) in items.iter().enumerate() {
            let tw = self.measure_w(&it.title, &self.fmt_card_sub);
            joined.push_str(&it.title);
            joined.push_str(SEP);
            spans.push((x, x + tw + sep_w, idx));
            x += tw + sep_w;
        }
        self.ticker_cache_key = key;
        self.ticker_joined = joined;
        self.ticker_loop_w = x.max(1.0);
        self.ticker_spans = spans;
    }

    /// Returns the URL of the scrolling headline currently positioned at `local_x` inside the ticker track.
    pub fn news_url_at(&mut self, fetched_at: i64, items: &[NewsItem], scroll_px: f32, local_x: f32) -> Option<String> {
        if items.is_empty() {
            return None;
        }
        self.ensure_ticker(fetched_at, items);
        let pos = (scroll_px + local_x.max(0.0)).rem_euclid(self.ticker_loop_w);
        let idx = self
            .ticker_spans
            .iter()
            .find(|(s, e, _)| pos >= *s && pos < *e)
            .map(|(_, _, i)| *i)
            .unwrap_or(0);
        items
            .get(idx)
            .map(|it| it.url.clone())
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    }

    /// Renders the Dynamic Island capsule or flush Notch Dock using `UpdateLayeredWindow`.
    /// When animating, draws a morphing pill centered inside the fixed backing DIB.
    pub fn render_island_layered(
        &mut self,
        hwnd: HWND,
        x: i32,
        y: i32,
        px_w: i32,
        px_h: i32,
        state: &AppState,
        pill_lw: f32,
        pill_lh: f32,
    ) {
        if !self.ensure_island_surface(px_w, px_h) {
            return;
        }
        let Some((rt, brush)) = self.ensure_island_rt() else {
            return;
        };
        let scale = state.edge_dpi_scale.max(0.5);
        let lw = px_w as f32 / scale;
        let is_notch = state.config.general.island_style == "notch";
        let use_rings = state.config.general.island_indicator == "rings";
        let theme = Theme::from_name(&state.config.general.theme);

        let pad_x = 3.0f32;
        let top_y = if is_notch { 0.0 } else { 2.0 };
        let w_inner = (pill_lw - pad_x * 2.0).max(44.0).min((lw - pad_x * 2.0).max(44.0));
        let h_inner = (pill_lh - if is_notch { 5.0 } else { 7.0 }).max(18.0);
        let pill_x = ((lw - w_inner) * 0.5).max(pad_x);
        let pill = RectF::new(pill_x, top_y, w_inner, h_inner);

        let morph = state.island_morph.clamp(0.0, 1.0);
        let hovered = state.edge_hovered;
        let open = state.panel_visible;
        let rad = if is_notch {
            11.0 + morph * 5.0
        } else {
            (pill.h * 0.5).min(18.0)
        };

        let (pills, worst) = if state.config.general.show_island_limits {
            state
                .usage
                .as_ref()
                .filter(|s| s.online)
                .map(island_pills)
                .unwrap_or_else(|| (Vec::new(), BarKind::Share))
        } else {
            (Vec::new(), BarKind::Share)
        };
        let age_label = state.usage.as_ref().and_then(|s| fmt_age(s.captured_at));
        let beacon = bar_color(&theme, worst);
        let bands = compute_island_bands(state, lw);
        let (time_s, date_s) = local_clock_strings(
            state.config.general.clock_24h,
            state.config.general.clock_show_seconds,
        );
        let weather_ok = state.weather.as_ref().filter(|w| w.has_temp());
        let has_clock = state.config.general.show_clock;
        let has_weather_cfg = state.config.general.show_weather;
        let media_playing = state.config.general.show_media && state.media.playing;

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

        // Layered soft drop shadow
        let shadow_alpha = if theme.is_light { 0.16 } else { 0.30 };
        if is_notch {
            self.fill_notch_shape(
                &rt,
                &brush,
                RectF::new(pill.x - 1.5, pill.y, pill.w + 3.0, pill.h + 3.5),
                rad + 1.0,
                rgba(0, 0, 0, shadow_alpha),
                None,
            );
        } else {
            fill_rr(
                &rt,
                &brush,
                RectF::new(pill.x - 1.5, pill.y + 2.5, pill.w + 3.0, pill.h + 2.0),
                rad + 1.5,
                rgba(0, 0, 0, shadow_alpha),
            );
            fill_rr(
                &rt,
                &brush,
                RectF::new(pill.x, pill.y + 1.5, pill.w, pill.h + 0.5),
                rad,
                rgba(0, 0, 0, shadow_alpha * 0.8),
            );
        }

        let toast_view = !open && !hovered && morph < 0.05 && state.island_toast.is_some();
        let body_col = if open {
            theme.island_bg_open
        } else if toast_view || hovered || morph > 0.05 {
            theme.island_bg_hover
        } else {
            theme.island_bg
        };
        let rim = if open {
            with_alpha(rgb(124, 92, 255), 0.78)
        } else if toast_view {
            let is_warn = state.island_toast_kind != 0;
            with_alpha(if is_warn { theme.status_warn } else { theme.status_ok }, 0.72)
        } else if state.timer.is_active() {
            with_alpha(theme.status_warn, 0.72)
        } else if (hovered || morph > 0.5) && worst >= BarKind::Warning {
            with_alpha(beacon, 0.75)
        } else if hovered || morph > 0.5 {
            theme.island_rim_hover
        } else if worst == BarKind::Critical {
            with_alpha(theme.status_crit, 0.65)
        } else {
            theme.island_rim
        };

        if is_notch {
            self.fill_notch_shape(&rt, &brush, pill, rad, body_col, Some((rim, 1.15)));
        } else {
            fill_rr(&rt, &brush, pill, rad, body_col);
            stroke_rr(&rt, &brush, pill, rad, rim, 1.15);
            // 1 px top specular glass highlight
            let hl_pad = rad.min(pill.w * 0.35);
            if pill.w > hl_pad * 2.0 + 6.0 {
                fill_rr(
                    &rt,
                    &brush,
                    RectF::new(pill.x + hl_pad, pill.y + 1.1, pill.w - hl_pad * 2.0, 1.0),
                    0.5,
                    theme.island_highlight,
                );
            }
        }

        let expanded_view = !open
            && morph >= 0.68
            && (bands.show_top_bar || bands.show_media || bands.show_reminder || bands.show_news || !pills.is_empty());
        let show_compact = !open && !toast_view && morph < 0.35;

        if toast_view {
            if let Some((ref badge, ref title)) = state.island_toast {
                let is_rem = state.island_toast_kind != 0;
                let accent = if is_rem { theme.status_warn } else { theme.status_ok };
                let accent_txt = if is_rem { theme.text_warn } else { theme.text_ok };
                let mid_y = pill.y + pill.h * 0.5;
                let cx = pill.x + 19.0;
                // Crisp vector check badge (amber for reminders, emerald for AI completions).
                fill_rr(&rt, &brush, RectF::new(cx - 8.5, mid_y - 8.5, 17.0, 17.0), 8.5, with_alpha(accent, 0.22));
                fill_rr(&rt, &brush, RectF::new(cx - 6.0, mid_y - 6.0, 12.0, 12.0), 6.0, accent);
                unsafe {
                    brush.SetColor(&rgb(12, 18, 14));
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx - 2.9, y: mid_y + 0.1 },
                        D2D_POINT_2F { x: cx - 0.8, y: mid_y + 2.3 },
                        &brush,
                        1.6,
                        None,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx - 0.8, y: mid_y + 2.3 },
                        D2D_POINT_2F { x: cx + 3.1, y: mid_y - 2.2 },
                        &brush,
                        1.6,
                        None,
                    );
                }
                let bx = cx + 14.0;
                let bw = if badge.len() >= 3 { 34.0 } else { 26.0 };
                let badge_rect = RectF::new(bx, mid_y - 8.5, bw, 17.0);
                fill_rr(&rt, &brush, badge_rect, 5.0, with_alpha(theme.island_text, 0.12));
                self.draw_text_on(&rt, &brush, badge, &self.fmt_pill, badge_rect, accent_txt, false);
                let tx = bx + bw + 7.0;
                let tw = (pill.right() - 14.0 - tx).max(40.0);
                self.draw_text_on(
                    &rt,
                    &brush,
                    title,
                    &self.fmt_card_sub,
                    RectF::new(tx, pill.y, tw, pill.h),
                    theme.island_text,
                    false,
                );
            }
        }
        let gx = pill.x + if expanded_view { 14.0 } else { 8.0 };
        let g_sq = if expanded_view { 4.3 } else { 3.5 };
        let g_gap = if expanded_view { 5.6 } else { 4.5 };
        let g_tot = g_gap + g_sq;
        let gy = if expanded_view {
            pill.y + 11.0
        } else {
            pill.y + (pill.h - g_tot) * 0.5
        };
        let g_rad = if expanded_view { 1.1 } else { 0.9 };
        let glyph_white = if theme.is_light { rgb(30, 41, 59) } else { rgb(243, 245, 250) };
        if !toast_view {
            fill_rr(&rt, &brush, RectF::new(gx, gy, g_sq, g_sq), g_rad, glyph_white);
            fill_rr(&rt, &brush, RectF::new(gx + g_gap, gy, g_sq, g_sq), g_rad, rgb(124, 92, 255));
            fill_rr(&rt, &brush, RectF::new(gx, gy + g_gap, g_sq, g_sq), g_rad, rgb(96, 165, 250));
            fill_rr(&rt, &brush, RectF::new(gx + g_gap, gy + g_gap, g_sq, g_sq), g_rad, glyph_white);
        }

        if toast_view {
            // already rendered above
        } else if expanded_view {
            let inner_x = pill.x + 14.0;
            let inner_w = (pill.w - 28.0).max(120.0);

            // Top row: Clock + Date (left) | City · Temp · Condition (right)
            if bands.show_top_bar {
                let ty = bands.top_y;
                let mut clock_end_x = gx + 18.0;
                if has_clock {
                    let clock_lbl = if state.config.general.show_date {
                        format!("{time_s}  ·  {date_s}")
                    } else {
                        time_s.clone()
                    };
                    let cw = self.measure_w(&clock_lbl, &self.fmt_card_sub).min(156.0);
                    self.draw_text_on(
                        &rt,
                        &brush,
                        &clock_lbl,
                        &self.fmt_card_sub,
                        RectF::new(gx + 18.0, ty, cw + 4.0, 18.0),
                        theme.island_text,
                        true,
                    );
                    clock_end_x = gx + 18.0 + cw + 8.0;
                }
                let right_edge = pill.right() - 14.0;
                if has_weather_cfg {
                    if let Some(w) = weather_ok {
                        let city_short: String = w.city.trim().chars().take(12).collect();
                        let wtxt = if !city_short.is_empty() {
                            format!("{city_short} · {} · {}", w.temp_short(), w.label())
                        } else {
                            format!("{} · {}", w.temp_short(), w.label())
                        };
                        let max_tw = (right_edge - clock_end_x - 24.0).clamp(48.0, 176.0);
                        let tw = self.measure_w(&wtxt, &self.fmt_card_sub).min(max_tw);
                        let tx = right_edge - tw;
                        let icon_cx = tx - 10.0;
                        self.draw_weather_icon(&rt, &brush, w.icon(), icon_cx, ty + 9.0, body_col);
                        self.draw_text_on(
                            &rt,
                            &brush,
                            &wtxt,
                            &self.fmt_card_sub,
                            RectF::new(tx, ty, tw + 2.0, 18.0),
                            theme.island_text,
                            true,
                        );
                    } else {
                        let wx_w = 110.0;
                        let wx_x = right_edge - wx_w;
                        let wtxt = if state.weather_loading {
                            "Weather…".to_string()
                        } else if let Some(err) = state.weather.as_ref().map(|w| w.error.as_str()).filter(|e| !e.is_empty()) {
                            if err.to_ascii_lowercase().contains("not found") {
                                "City not found".to_string()
                            } else if err.chars().count() > 16 {
                                format!("{}…", err.chars().take(15).collect::<String>())
                            } else {
                                err.to_string()
                            }
                        } else {
                            "Set city".into()
                        };
                        self.draw_text_on(
                            &rt,
                            &brush,
                            &wtxt,
                            &self.fmt_pill,
                            RectF::new(wx_x, ty, wx_w, 18.0),
                            theme.island_muted,
                            false,
                        );
                    }
                }
                fill_rr(&rt, &brush, RectF::new(inner_x, ty + 21.0, inner_w, 1.0), 0.5, theme.divider);
            }

            // Media row: Track — Artist + clickable ⏮ ⏯ ⏭ buttons
            if bands.show_media {
                let my = bands.media_y;
                let tx_x = if bands.show_top_bar { inner_x } else { gx + 18.0 };
                let btn_left = bands.media_prev.x;
                let eq_col = if state.media.playing { theme.status_ok } else { theme.island_muted };
                fill_rr(&rt, &brush, RectF::new(tx_x, my + 10.0, 2.2, 6.0), 1.0, eq_col);
                fill_rr(&rt, &brush, RectF::new(tx_x + 3.8, my + 6.0, 2.2, 10.0), 1.0, eq_col);
                fill_rr(&rt, &brush, RectF::new(tx_x + 7.6, my + 8.5, 2.2, 7.5), 1.0, eq_col);
                let title_w = (btn_left - 8.0 - (tx_x + 15.0)).max(60.0);
                self.draw_text_on(
                    &rt,
                    &brush,
                    &state.media.display_line(),
                    &self.fmt_card_sub,
                    RectF::new(tx_x + 15.0, my + 1.0, title_w, 20.0),
                    theme.island_text,
                    false,
                );
                for (rect, kind) in [
                    (bands.media_prev, "prev"),
                    (bands.media_play, if state.media.playing { "pause" } else { "play" }),
                    (bands.media_next, "next"),
                ] {
                    fill_rr(&rt, &brush, rect, 5.0, with_alpha(theme.island_text, 0.10));
                    self.draw_media_glyph(&rt, &brush, kind, rect, theme.island_text);
                }
                if bands.show_limits || bands.show_reminder || bands.show_news {
                    fill_rr(&rt, &brush, RectF::new(inner_x, my + 24.5, inner_w, 1.0), 0.5, theme.divider);
                }
            }

            // Reminder row (local persistent note / due alert — click to mark done)
            if bands.show_reminder {
                if let Some(rem) = state.reminders.top_active() {
                    let rr = bands.reminder_rect;
                    let offset_secs = (state.config.monitor.utc_offset_hours * 3600.0) as i64;
                    let (rtxt, due) = crate::reminders::format_reminder_line(rem, state.config.general.clock_24h, offset_secs);
                    let dot_col = if due { theme.status_warn } else { rgb(167, 139, 250) };
                    fill_rr(&rt, &brush, RectF::new(rr.x + 1.0, rr.y + 6.5, 6.0, 6.0), 3.0, dot_col);
                    self.draw_text_on(
                        &rt,
                        &brush,
                        &rtxt,
                        &self.fmt_card_sub,
                        RectF::new(rr.x + 13.0, rr.y, rr.w - 42.0, rr.h),
                        if due { theme.text_warn } else { theme.island_text },
                        true,
                    );
                    self.draw_text_on(
                        &rt,
                        &brush,
                        "Done",
                        &self.fmt_pill,
                        RectF::new(rr.right() - 28.0, rr.y, 28.0, rr.h),
                        theme.island_muted,
                        false,
                    );
                    if bands.show_limits || bands.show_news {
                        fill_rr(&rt, &brush, RectF::new(inner_x, rr.bottom() + 1.5, inner_w, 1.0), 0.5, theme.divider);
                    }
                }
            }

            // AI Limits section: CL and CX in the first row, A1..A4 in the second; stacked hourly/weekly bars
            if bands.show_limits && !pills.is_empty() {
                let dual = state
                    .usage
                    .as_ref()
                    .filter(|s| s.online)
                    .map(island_dual_pills)
                    .unwrap_or_default();
                if !dual.is_empty() {
                    let ly = bands.limits_y;
                    let draw_bar = |x: f32, w: f32, y: f32, bar_h: f32, bar: &crate::usage::IslandWindowBar| {
                        fill_rr(&rt, &brush, RectF::new(x, y, w, bar_h), bar_h * 0.5, theme.track_bg);
                        if bar.frac > 0.005 {
                            fill_rr(
                                &rt,
                                &brush,
                                RectF::new(x, y, (w * bar.frac).max(bar_h), bar_h),
                                bar_h * 0.5,
                                bar_color(&theme, bar.kind),
                            );
                        }
                    };
                    let is_top = |short: &str| short == "CL" || short == "CX";
                    let gap = 8.0;
                    let mut ry = ly;
                    for top_row in [true, false] {
                        let row: Vec<_> = dual.iter().filter(|p| is_top(&p.short) == top_row).collect();
                        if row.is_empty() {
                            continue;
                        }
                        let n = row.len() as f32;
                        let cw = ((inner_w - gap * (n - 1.0)) / n).max(24.0);
                        let mut x = inner_x;
                        for acc in row {
                            let hfg = match acc.header_kind {
                                BarKind::Critical => theme.text_crit,
                                BarKind::Warning => theme.text_warn,
                                BarKind::Ok if top_row => theme.island_text,
                                BarKind::Ok => theme.text_ok,
                                BarKind::Share => theme.island_muted,
                            };
                            self.draw_text_on(&rt, &brush, &acc.short, &self.fmt_pill, RectF::new(x, ry, cw, 11.5), hfg, false);
                            draw_bar(x, cw, ry + 13.5, 4.0, &acc.h5);
                            draw_bar(x, cw, ry + 20.5, 4.0, &acc.d7);
                            x += cw + gap;
                        }
                        ry += crate::ui::ISLAND_LIMIT_ROW_H;
                    }
                }
            }

            // News headline marquee row at the bottom (above footer)
            if bands.show_news {
                let nr = bands.news_rect;
                if bands.show_limits {
                    fill_rr(&rt, &brush, RectF::new(inner_x, nr.y - 4.0, inner_w, 1.0), 0.5, theme.divider);
                }
                let tag = RectF::new(nr.x, nr.y + 3.0, 22.0, 13.0);
                fill_rr(&rt, &brush, tag, 3.5, with_alpha(rgb(6, 182, 212), 0.28));
                self.draw_text_on(&rt, &brush, "NW", &self.fmt_pill, tag, rgb(103, 232, 249), false);
                let text_area = RectF::new(nr.x + 28.0, nr.y, (nr.w - 60.0).max(60.0), nr.h);
                if state.news_loading {
                    self.draw_text_on(&rt, &brush, "Loading headlines…", &self.fmt_card_sub, text_area, theme.island_muted, false);
                } else if let Some(n) = &state.news {
                    if !n.items.is_empty() {
                        self.ensure_ticker(n.fetched_at, &n.items);
                        let loop_w = self.ticker_loop_w;
                        let scroll = state.news_scroll_px.rem_euclid(loop_w);
                        let active_idx = self
                            .ticker_spans
                            .iter()
                            .find(|(s, e, _)| scroll >= *s && scroll < *e)
                            .map(|(_, _, i)| *i)
                            .unwrap_or(0);
                        unsafe {
                            rt.PushAxisAlignedClip(
                                &D2D_RECT_F {
                                    left: text_area.x,
                                    top: text_area.y,
                                    right: text_area.right(),
                                    bottom: text_area.bottom(),
                                },
                                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            );
                        }
                        let x1 = text_area.x - scroll;
                        self.draw_text_on(
                            &rt,
                            &brush,
                            &self.ticker_joined,
                            &self.fmt_card_sub,
                            RectF::new(x1, nr.y, loop_w + 8.0, nr.h),
                            theme.island_text,
                            false,
                        );
                        if x1 + loop_w < text_area.right() {
                            self.draw_text_on(
                                &rt,
                                &brush,
                                &self.ticker_joined,
                                &self.fmt_card_sub,
                                RectF::new(x1 + loop_w, nr.y, loop_w + 8.0, nr.h),
                                theme.island_text,
                                false,
                            );
                        }
                        unsafe {
                            rt.PopAxisAlignedClip();
                        }
                        let ctr = format!("{}/{}", active_idx + 1, n.items.len());
                        self.draw_text_on(
                            &rt,
                            &brush,
                            &ctr,
                            &self.fmt_pill,
                            RectF::new(nr.right() - 25.0, nr.y, 25.0, nr.h),
                            theme.island_muted,
                            true,
                        );
                    } else if !n.error.is_empty() {
                        self.draw_text_on(&rt, &brush, "News offline · Click to retry", &self.fmt_card_sub, text_area, theme.island_muted, false);
                    } else {
                        self.draw_text_on(&rt, &brush, "No headlines", &self.fmt_card_sub, text_area, theme.island_muted, false);
                    }
                } else {
                    self.draw_text_on(&rt, &brush, "Click to load headlines", &self.fmt_card_sub, text_area, theme.island_muted, false);
                }
            }

            let mut footer_parts = Vec::new();
            if state.timer.is_active() {
                footer_parts.push(format!("Timer {}", state.timer.format_mmss()));
            }
            if !state.shelf.items.is_empty() {
                footer_parts.push(format!("Shelf: {}", state.shelf.items.len()));
            }
            if state.config.general.show_today_sessions {
                if let Some(n) = state.usage.as_ref().map(|s| s.today_sessions.len()).filter(|&n| n > 0) {
                    footer_parts.push(format!("Sessions: {n}"));
                }
            }
            if state.usage_loading {
                footer_parts.push("Updating…".to_string());
            } else if let Some(age) = age_label {
                if bands.show_limits {
                    footer_parts.push(format!("Updated {age}"));
                }
            }
            footer_parts.push("Click to open".to_string());
            self.draw_text_on(
                &rt,
                &brush,
                &footer_parts.join(" · "),
                &self.fmt_pill,
                RectF::new(inner_x, pill.bottom() - 16.0, inner_w, 12.0),
                theme.island_muted,
                true,
            );
        } else if show_compact || open {
            let mid_y = pill.y + pill.h * 0.5;
            let mut x_cur = gx + g_tot + 5.0;
            if state.timer.is_active() {
                let cx = x_cur + 5.0;
                self.draw_ring(
                    &rt,
                    &brush,
                    cx,
                    mid_y,
                    4.6,
                    state.timer.progress(),
                    theme.track_bg,
                    theme.status_warn,
                    1.5,
                );
                let txt = state.timer.format_mmss();
                let tw = (pill.right() - 7.0 - (cx + 7.0)).max(24.0);
                self.draw_text_on(
                    &rt,
                    &brush,
                    &txt,
                    &self.fmt_pill,
                    RectF::new(cx + 7.0, pill.y, tw, pill.h),
                    theme.text_warn,
                    true,
                );
            } else {
                // Optional tiny playing equalizer glyph
                if media_playing {
                    let eq = theme.status_ok;
                    fill_rr(&rt, &brush, RectF::new(x_cur, mid_y - 1.5, 1.8, 4.5), 0.8, eq);
                    fill_rr(&rt, &brush, RectF::new(x_cur + 2.8, mid_y - 4.0, 1.8, 7.5), 0.8, eq);
                    fill_rr(&rt, &brush, RectF::new(x_cur + 5.6, mid_y - 2.5, 1.8, 5.5), 0.8, eq);
                    x_cur += 11.0;
                }
                // Optional compact live clock (+ temperature)
                if has_clock || weather_ok.is_some() {
                    let mut segs = Vec::new();
                    if has_clock {
                        segs.push(time_s.clone());
                    }
                    if let Some(w) = weather_ok {
                        segs.push(w.temp_short());
                    }
                    let txt = segs.join(" · ");
                    let est_w = (txt.chars().count() as f32 * 5.8).max(28.0);
                    let max_t = if !pills.is_empty() {
                        (pill.right() - 52.0 - x_cur).max(28.0)
                    } else {
                        (pill.right() - 8.0 - x_cur).max(28.0)
                    };
                    let tw = est_w.min(max_t);
                    self.draw_text_on(
                        &rt,
                        &brush,
                        &txt,
                        &self.fmt_pill,
                        RectF::new(x_cur, pill.y, tw, pill.h),
                        theme.island_text,
                        true,
                    );
                    x_cur += tw + 4.0;
                    if !pills.is_empty() {
                        fill_rr(&rt, &brush, RectF::new(x_cur, mid_y - 3.5, 0.9, 7.0), 0.45, theme.divider);
                        x_cur += 4.5;
                    }
                }
                if !pills.is_empty() {
                    let top_pills: Vec<_> = pills.iter().filter(|p| p.0 == "CL" || p.0 == "CX").collect();
                    let ag_pills: Vec<_> = pills.iter().filter(|p| p.0 != "CL" && p.0 != "CX").collect();
                    let avail_dots = (top_pills.len() + ag_pills.len()).max(1);
                    let sep_w = if !top_pills.is_empty() && !ag_pills.is_empty() { 4.0 } else { 0.0 };
                    let avail_w = (pill.right() - 7.0 - x_cur - sep_w).max(16.0);
                    let step = (avail_w / avail_dots as f32).min(if use_rings { 8.4 } else { 6.4 });
                    let dot_sz = 4.2f32;

                    let draw_ind = |cx_left: f32, frac: f32, kind: BarKind| {
                        let col = bar_color(&theme, kind);
                        if use_rings {
                            self.draw_ring(
                                &rt,
                                &brush,
                                cx_left + step * 0.5,
                                mid_y,
                                3.0,
                                if kind == BarKind::Share { 0.25 } else { frac },
                                theme.track_bg,
                                col,
                                1.35,
                            );
                        } else {
                            let dx = cx_left + (step - dot_sz) * 0.5;
                            let dy = mid_y - dot_sz * 0.5;
                            if kind >= BarKind::Warning {
                                fill_rr(
                                    &rt,
                                    &brush,
                                    RectF::new(dx - 1.2, dy - 1.2, dot_sz + 2.4, dot_sz + 2.4),
                                    (dot_sz + 2.4) * 0.5,
                                    with_alpha(col, 0.30),
                                );
                            }
                            fill_rr(&rt, &brush, RectF::new(dx, dy, dot_sz, dot_sz), dot_sz * 0.5, col);
                        }
                    };

                    for p in &top_pills {
                        draw_ind(x_cur, p.3, p.4);
                        x_cur += step;
                    }
                    if !top_pills.is_empty() && !ag_pills.is_empty() {
                        fill_rr(&rt, &brush, RectF::new(x_cur + 1.5, mid_y - 3.0, 0.9, 6.0), 0.45, theme.divider);
                        x_cur += sep_w;
                    }
                    for p in &ag_pills {
                        draw_ind(x_cur, p.3, p.4);
                        x_cur += step;
                    }
                } else if !has_clock && weather_ok.is_none() && !media_playing {
                    let label = if state.usage_loading { "Reading…" } else { "LaunchDeck" };
                    self.draw_text_on(
                        &rt,
                        &brush,
                        label,
                        &self.fmt_pill,
                        RectF::new(x_cur, pill.y, (pill.right() - 10.0 - x_cur).max(30.0), pill.h),
                        theme.island_text,
                        false,
                    );
                }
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
