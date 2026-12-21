use crate::config::{expand_env, ItemConfig, ItemKind};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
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
    CreateBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetIconInfo, HICON, ICONINFO,
};

const MAX_CACHED_ICONS: usize = 160;

#[derive(Default)]
pub struct IconCache {
    entries: HashMap<String, Option<ID2D1Bitmap>>,
}

impl IconCache {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn get_or_load(
        &mut self,
        rt: &ID2D1RenderTarget,
        item: &ItemConfig,
    ) -> Option<ID2D1Bitmap> {
        if item.badge_only {
            return None;
        }
        // Skip expensive icon probing for URL/System builtins/UWP that use crisp badges.
        if !matches!(item.kind, ItemKind::App | ItemKind::Cli) {
            return None;
        }
        let target = expand_env(item.target.trim());
        if target.is_empty() {
            return None;
        }
        if item.kind == ItemKind::Cli && !Path::new(&target).exists() {
            return None;
        }
        if let Some(existing) = self.entries.get(&target) {
            return existing.clone();
        }
        if self.entries.len() >= MAX_CACHED_ICONS {
            self.entries.clear();
        }
        let loaded = if Path::new(&target).exists() {
            load_shell_icon_bitmap(rt, &target)
        } else {
            None
        };
        self.entries.insert(target, loaded.clone());
        loaded
    }
}

fn load_shell_icon_bitmap(rt: &ID2D1RenderTarget, path: &str) -> Option<ID2D1Bitmap> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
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
        let w = 32usize;
        let h = 32usize;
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
                // Dark slate rounded square background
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

    // Draw crisp 2x2 rounded grid tiles inside the badge.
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
