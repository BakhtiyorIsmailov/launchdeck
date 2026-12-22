use crate::config::{expand_env, wide_null, ItemConfig, ItemKind};
use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_PROPERTIES,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX,
    SHIL_EXTRALARGE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetIconInfo, HICON, ICONINFO,
};

const MAX_CACHED_ICONS: usize = 160;
const EVICT_BATCH: usize = 24;

#[derive(Default)]
pub struct IconCache {
    entries: HashMap<String, Option<ID2D1Bitmap>>,
    order: VecDeque<String>,
    last_hi_dpi: bool,
}

impl IconCache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub fn get_or_load(
        &mut self,
        rt: &ID2D1RenderTarget,
        item: &ItemConfig,
        scale: f32,
    ) -> Option<ID2D1Bitmap> {
        if item.badge_only {
            return None;
        }
        if !matches!(item.kind, ItemKind::App | ItemKind::Cli) {
            return None;
        }
        let hi_dpi = scale >= 1.25;
        if hi_dpi != self.last_hi_dpi {
            self.clear();
            self.last_hi_dpi = hi_dpi;
        }
        let target = expand_env(item.target.trim());
        if target.is_empty() {
            return None;
        }
        if item.kind == ItemKind::Cli && !Path::new(&target).exists() {
            return None;
        }
        if let Some(existing) = self.entries.get(&target).cloned() {
            // Move accessed key to back (simple LRU).
            if let Some(pos) = self.order.iter().position(|k| k == &target) {
                if pos + 1 != self.order.len() {
                    if let Some(k) = self.order.remove(pos) {
                        self.order.push_back(k);
                    }
                }
            }
            return existing;
        }
        if self.entries.len() >= MAX_CACHED_ICONS {
            for _ in 0..EVICT_BATCH {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                } else {
                    break;
                }
            }
        }
        let loaded = if Path::new(&target).exists() {
            load_shell_icon_bitmap(rt, &target, hi_dpi)
        } else {
            None
        };
        self.order.push_back(target.clone());
        self.entries.insert(target, loaded.clone());
        loaded
    }
}

fn load_shell_icon_bitmap(rt: &ID2D1RenderTarget, path: &str, hi_dpi: bool) -> Option<ID2D1Bitmap> {
    let wide = wide_null(path);
    if hi_dpi {
        // Fetch crisp 48x48 shell icon via SHIL_EXTRALARGE when running at >= 125% DPI.
        let mut sfi = SHFILEINFOW::default();
        let res = unsafe {
            SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut sfi),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_SYSICONINDEX,
            )
        };
        if res != 0 {
            if let Ok(ilist) = unsafe { SHGetImageList::<IImageList>(SHIL_EXTRALARGE as i32) } {
                if let Ok(hicon) = unsafe { ilist.GetIcon(sfi.iIcon, ILD_TRANSPARENT.0) } {
                    if !hicon.is_invalid() {
                        let bitmap = hicon_to_d2d_bitmap(rt, hicon);
                        unsafe {
                            let _ = DestroyIcon(hicon);
                        }
                        if bitmap.is_some() {
                            return bitmap;
                        }
                    }
                }
            }
        }
    }
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 || sfi.hIcon.is_invalid() {
        return None;
    }
    let bitmap = hicon_to_d2d_bitmap(rt, sfi.hIcon);
    unsafe {
        let _ = DestroyIcon(sfi.hIcon);
    }
    bitmap
}

fn hicon_to_d2d_bitmap(rt: &ID2D1RenderTarget, hicon: HICON) -> Option<ID2D1Bitmap> {
    let mut ii = ICONINFO::default();
    unsafe {
        if GetIconInfo(hicon, &mut ii).is_err() {
            return None;
        }
    }
    let result = (|| {
        if ii.hbmColor.is_invalid() {
            return None;
        }
        // Query actual icon bitmap dimensions instead of assuming 32x32.
        let mut bm = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                ii.hbmColor,
                size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            )
        };
        let (w, h) = if got > 0 && bm.bmWidth > 0 && bm.bmHeight > 0 && bm.bmWidth <= 256 && bm.bmHeight <= 256 {
            (bm.bmWidth as usize, bm.bmHeight as usize)
        } else {
            (32usize, 32usize)
        };
        let hdc = unsafe { CreateCompatibleDC(None) };
        if hdc.is_invalid() {
            return None;
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; w * h * 4];
        let lines = unsafe {
            GetDIBits(
                hdc,
                ii.hbmColor,
                0,
                h as u32,
                Some(pixels.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 {
            unsafe {
                let _ = DeleteDC(hdc);
            }
            return None;
        }

        // If all alpha bytes are 0, derive alpha from hbmMask (legacy icons).
        let any_alpha = pixels.chunks_exact(4).any(|px| px[3] != 0);
        if !any_alpha && !ii.hbmMask.is_invalid() {
            let mut mask = vec![0u8; w * h * 4];
            let mlines = unsafe {
                GetDIBits(
                    hdc,
                    ii.hbmMask,
                    0,
                    h as u32,
                    Some(mask.as_mut_ptr() as *mut _),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mlines > 0 {
                for i in 0..(w * h) {
                    let is_transparent = mask[i * 4] > 128;
                    pixels[i * 4 + 3] = if is_transparent { 0 } else { 255 };
                }
            } else {
                for px in pixels.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        }
        unsafe {
            let _ = DeleteDC(hdc);
        }

        // Premultiply RGB by alpha for Direct2D.
        for px in pixels.chunks_exact_mut(4) {
            let a = px[3] as u16;
            px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
        }

        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
            width: w as u32,
            height: h as u32,
        };
        unsafe {
            rt.CreateBitmap(size, Some(pixels.as_ptr() as *const _), (w * 4) as u32, &props)
                .ok()
        }
    })();

    unsafe {
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(ii.hbmColor);
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask);
        }
    }
    result
}

/// Creates a crisp 32x32 programmatic LaunchDeck icon (rounded dark tile + 2x2 grid with accent).
pub fn create_app_hicon() -> Option<HICON> {
    let w = 32usize;
    let h = 32usize;
    let mut bgra = vec![0u8; w * h * 4];
    let mut mask = vec![0u8; w * h / 8]; // 1bpp AND mask (0 = opaque)

    let set_px = |buf: &mut [u8], x: usize, y: usize, r: u8, g: u8, b: u8, a: u8| {
        let i = (y * w + x) * 4;
        buf[i] = b;
        buf[i + 1] = g;
        buf[i + 2] = r;
        buf[i + 3] = a;
    };

    for y in 0..h {
        for x in 0..w {
            let dx = if x < 7 {
                7.0 - (x as f32 + 0.5)
            } else if x >= w - 7 {
                (x as f32 + 0.5) - (w - 7) as f32
            } else {
                0.0
            };
            let dy = if y < 7 {
                7.0 - (y as f32 + 0.5)
            } else if y >= h - 7 {
                (y as f32 + 0.5) - (h - 7) as f32
            } else {
                0.0
            };
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 7.0 {
                let edge_highlight = dist > 5.8;
                if edge_highlight {
                    set_px(&mut bgra, x, y, 76, 130, 214, 255);
                } else {
                    set_px(&mut bgra, x, y, 26, 29, 38, 255);
                }
            } else {
                let bit_idx = y * w + x;
                mask[bit_idx / 8] |= 1 << (7 - (bit_idx % 8));
            }
        }
    }

    let tiles = [
        (7usize, 7usize, (226u8, 232u8, 244u8)),   // top-left
        (17usize, 7usize, (124u8, 92u8, 255u8)),   // top-right (accent)
        (7usize, 17usize, (96u8, 165u8, 250u8)),   // bottom-left
        (17usize, 17usize, (226u8, 232u8, 244u8)), // bottom-right
    ];
    for (tx, ty, (r, g, b)) in tiles {
        for y in ty..(ty + 8) {
            for x in tx..(tx + 8) {
                let is_corner = (x == tx || x == tx + 7) && (y == ty || y == ty + 7);
                if !is_corner {
                    set_px(&mut bgra, x, y, r, g, b, 255);
                }
            }
        }
    }

    unsafe {
        let hbm_color = CreateBitmap(w as i32, h as i32, 1, 32, Some(bgra.as_ptr() as *const _));
        if hbm_color.is_invalid() {
            return None;
        }
        let hbm_mask = CreateBitmap(w as i32, h as i32, 1, 1, Some(mask.as_ptr() as *const _));
        if hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_color);
            return None;
        }
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}
