//! Icon extraction and caching for Win32 executables, UWP Store apps (AUMID),
//! indirect DLL resource paths, System Sounds, and fallback icons.
//!
//! All resolved icons are converted to 32-bit premultiplied BGRA (`DXGI_FORMAT_B8G8R8A8_UNORM`
//! with `D2D1_ALPHA_MODE_PREMULTIPLIED`) ready for Direct2D `ID2D1Bitmap` creation.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;

use tracing::debug;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, LoadIconW, PrivateExtractIconsW, HICON, ICONINFO, IDI_APPLICATION,
};

use crate::domain::IconKey;

/// Default target icon edge length in pixels.
pub const DEFAULT_ICON_SIZE: u32 = 32;

/// 32-bit premultiplied BGRA bitmap ready for Direct2D `ID2D1Bitmap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    /// Row-major top-down pixels (`width * height * 4` bytes), premultiplied BGRA.
    pub premultiplied_bgra: Vec<u8>,
}

/// Parsed indirect resource icon specification (e.g. `@%SystemRoot%\System32\AudioSrv.Dll,-203`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceIconSpec {
    pub path: String,
    pub index: i32,
}

/// Resolves [`IconKey`] entries to cached premultiplied BGRA [`IconBitmap`] instances.
#[derive(Debug)]
pub struct IconResolver {
    cache: HashMap<IconKey, Option<Arc<IconBitmap>>>,
    icon_size: u32,
}

impl Default for IconResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl IconResolver {
    /// Creates a new `IconResolver` targeting [`DEFAULT_ICON_SIZE`] (32x32).
    pub fn new() -> Self {
        Self::with_size(DEFAULT_ICON_SIZE)
    }

    /// Creates a new `IconResolver` targeting `icon_size x icon_size` pixels.
    pub fn with_size(icon_size: u32) -> Self {
        Self {
            cache: HashMap::new(),
            icon_size: icon_size.max(16),
        }
    }

    /// Resolves `key`, returning a cached `Arc<IconBitmap>` when previously loaded.
    pub fn resolve(&mut self, key: &IconKey) -> Option<Arc<IconBitmap>> {
        if let Some(cached) = self.cache.get(key) {
            return cached.clone();
        }

        let resolved = self.resolve_uncached(key).map(Arc::new);
        self.cache.insert(key.clone(), resolved.clone());
        resolved
    }

    /// Clears all cached icons.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// Returns the number of cached entries (including negative cache entries).
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    fn resolve_uncached(&self, key: &IconKey) -> Option<IconBitmap> {
        match key {
            IconKey::ExecutablePath(path) => self
                .resolve_executable_icon(path)
                .or_else(|| self.resolve_default_app_icon()),
            IconKey::AppUserModelId(aumid) => self
                .resolve_uwp_aumid_icon(aumid)
                .or_else(|| self.resolve_default_app_icon()),
            IconKey::ResourcePath(raw) => self
                .resolve_resource_path_icon(raw)
                .or_else(|| self.resolve_default_app_icon()),
            IconKey::SystemSounds => self
                .resolve_system_sounds_icon()
                .or_else(|| self.resolve_default_app_icon()),
            IconKey::DefaultApp => self.resolve_default_app_icon(),
        }
    }

    fn resolve_executable_icon(&self, path: &str) -> Option<IconBitmap> {
        let expanded = expand_env_vars(path);
        if expanded.trim().is_empty() {
            return None;
        }

        if let Some(hicon) = extract_icon_private(&expanded, 0, self.icon_size) {
            let guard = OwnedIcon(hicon);
            if let Some(bmp) = hicon_to_icon_bitmap(guard.0) {
                return Some(bmp);
            }
        }

        let wide = to_wide_null(&expanded);
        let mut large_icon = HICON::default();
        // SAFETY: `wide` is null-terminated UTF-16; `large_icon` receives one extracted HICON.
        let extracted =
            unsafe { ExtractIconExW(PCWSTR(wide.as_ptr()), 0, Some(&mut large_icon), None, 1) };
        if extracted > 0 && !large_icon.is_invalid() {
            let guard = OwnedIcon(large_icon);
            if let Some(bmp) = hicon_to_icon_bitmap(guard.0) {
                return Some(bmp);
            }
        }

        // Fallback to Shell item image factory for high-DPI or shell-associated executables.
        if let Some(bmp) = self.resolve_shell_item_icon(&expanded) {
            return Some(bmp);
        }

        debug!(path = %expanded, "No icon extracted for executable path");
        None
    }

    fn resolve_shell_item_icon(&self, parsing_name: &str) -> Option<IconBitmap> {
        let wide = to_wide_null(parsing_name);

        // SAFETY: Called on UI STA thread where COM is initialized; `wide` is null-terminated.
        let factory: IShellItemImageFactory =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;

        let size = SIZE {
            cx: self.icon_size as i32,
            cy: self.icon_size as i32,
        };

        // SAFETY: `factory` is a valid COM interface; returned `HBITMAP` is owned and freed by `OwnedBitmap`.
        let hbitmap =
            unsafe { factory.GetImage(size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK) }.ok()?;
        if hbitmap.is_invalid() {
            return None;
        }

        let guard = OwnedBitmap(hbitmap);
        hbitmap_to_icon_bitmap(guard.0)
    }

    fn resolve_uwp_aumid_icon(&self, aumid: &str) -> Option<IconBitmap> {
        let trimmed = aumid.trim();
        if trimmed.is_empty() {
            return None;
        }

        let parsing_name = format!(r"shell:AppsFolder\{trimmed}");
        self.resolve_shell_item_icon(&parsing_name)
    }

    fn resolve_resource_path_icon(&self, raw: &str) -> Option<IconBitmap> {
        let spec = parse_resource_path(raw)?;
        let hicon = extract_icon_private(&spec.path, spec.index, self.icon_size)?;
        let guard = OwnedIcon(hicon);
        hicon_to_icon_bitmap(guard.0)
    }

    fn resolve_system_sounds_icon(&self) -> Option<IconBitmap> {
        const CANDIDATES: &[&str] = &[
            r"@%SystemRoot%\System32\AudioSrv.Dll,-203",
            r"@%SystemRoot%\System32\imageres.dll,-109",
            r"@%SystemRoot%\System32\SndVolSSO.dll,-120",
        ];

        for candidate in CANDIDATES {
            if let Some(bmp) = self.resolve_resource_path_icon(candidate) {
                return Some(bmp);
            }
        }
        None
    }

    fn resolve_default_app_icon(&self) -> Option<IconBitmap> {
        // SAFETY: Loading shared system stock icon `IDI_APPLICATION` does not transfer ownership.
        if let Ok(hicon) = unsafe { LoadIconW(HINSTANCE::default(), IDI_APPLICATION) } {
            if !hicon.is_invalid() {
                if let Some(bmp) = hicon_to_icon_bitmap(hicon) {
                    return Some(bmp);
                }
            }
        }
        Some(generate_fallback_icon(self.icon_size))
    }
}

/// Parses an indirect Windows icon resource path such as
/// `@%SystemRoot%\System32\AudioSrv.Dll,-203` or `C:\Windows\System32\imageres.dll,-109`.
pub fn parse_resource_path(raw: &str) -> Option<ResourceIconSpec> {
    let trimmed = raw.trim().trim_matches('"');
    let without_at = trimmed.strip_prefix('@').unwrap_or(trimmed).trim();
    if without_at.is_empty() {
        return None;
    }

    let (path_part, index) = match without_at.rsplit_once(',') {
        Some((p, idx_str)) => {
            let parsed_idx = idx_str.trim().parse::<i32>().ok()?;
            (p.trim(), parsed_idx)
        }
        None => (without_at, 0),
    };

    let expanded = expand_env_vars(path_part.trim_matches('"'));
    if expanded.is_empty() {
        return None;
    }

    Some(ResourceIconSpec {
        path: expanded,
        index,
    })
}

/// Expands `%VAR%` environment variable placeholders using the process environment.
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let var_name = &after_start[..end];
            if !var_name.is_empty() {
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var_name);
                    out.push('%');
                }
            } else {
                out.push_str("%%");
            }
            rest = &after_start[end + 1..];
        } else {
            out.push('%');
            rest = after_start;
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Converts straight-alpha BGRA pixels in-place to premultiplied-alpha BGRA.
pub fn premultiply_bgra_in_place(bgra: &mut [u8]) {
    for px in bgra.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Icon handle is owned exclusively by this guard.
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Bitmap handle is owned exclusively by this guard.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

struct OwnedDc(HDC);

impl Drop for OwnedDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Memory DC was created by `CreateCompatibleDC`.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

fn extract_icon_private(path: &str, index: i32, size: u32) -> Option<HICON> {
    let wide = to_wide_null(path);
    if wide.len() > 260 {
        return None;
    }
    let mut path_buf = [0u16; 260];
    path_buf[..wide.len()].copy_from_slice(&wide);

    let mut hicon = [HICON::default()];
    let mut icon_id: u32 = 0;

    // SAFETY: `path_buf` is null-terminated within 260 UTF-16 code units; `hicon` and `icon_id` are valid.
    let extracted = unsafe {
        PrivateExtractIconsW(
            &path_buf,
            index,
            size as i32,
            size as i32,
            Some(&mut hicon),
            Some(&raw mut icon_id),
            0,
        )
    };

    if extracted > 0 && !hicon[0].is_invalid() {
        Some(hicon[0])
    } else {
        None
    }
}

fn hicon_to_icon_bitmap(hicon: HICON) -> Option<IconBitmap> {
    let mut info = ICONINFO::default();
    // SAFETY: `hicon` is valid; returned bitmaps are wrapped in RAII guards immediately.
    unsafe { GetIconInfo(hicon, &mut info) }.ok()?;
    let color_guard = OwnedBitmap(info.hbmColor);
    let mask_guard = OwnedBitmap(info.hbmMask);

    if color_guard.0.is_invalid() {
        return None;
    }

    let (width, height, mut pixels) = read_dib_bgra(color_guard.0)?;

    // Legacy 24-bit/non-alpha icons leave all alpha bytes at 0 and encode transparency in `hbmMask`.
    let has_any_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !has_any_alpha && !mask_guard.0.is_invalid() {
        if let Some((mw, mh, mask_pixels)) = read_dib_bgra(mask_guard.0) {
            if mw == width && mh == height {
                for (px, mask_px) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask_pixels.as_chunks::<4>().0.iter())
                {
                    // In Win32 icon masks, white (0xFF) = transparent, black (0x00) = opaque.
                    px[3] = if mask_px[0] == 0 { 255 } else { 0 };
                }
            } else {
                for px in pixels.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        }
    }

    premultiply_bgra_in_place(&mut pixels);

    Some(IconBitmap {
        width,
        height,
        premultiplied_bgra: pixels,
    })
}

fn hbitmap_to_icon_bitmap(hbitmap: HBITMAP) -> Option<IconBitmap> {
    let (width, height, mut pixels) = read_dib_bgra(hbitmap)?;
    let has_any_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !has_any_alpha {
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    premultiply_bgra_in_place(&mut pixels);
    Some(IconBitmap {
        width,
        height,
        premultiplied_bgra: pixels,
    })
}

fn read_dib_bgra(hbitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    // SAFETY: `bm` has size `size_of::<BITMAP>()` and receives bitmap metadata.
    let bytes = unsafe {
        GetObjectW(
            HGDIOBJ(hbitmap.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bm).cast::<c_void>()),
        )
    };
    if bytes == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }

    let width = bm.bmWidth as u32;
    let height = bm.bmHeight.unsigned_abs();
    let dc = OwnedDc(unsafe { CreateCompatibleDC(HDC::default()) });
    if dc.0.is_invalid() {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height requests a top-down DIB matching Direct2D scanline order.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    // SAFETY: `pixels` holds `width * height * 4` bytes matching `bmi`.
    let scanlines = unsafe {
        GetDIBits(
            dc.0,
            hbitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };

    if scanlines == 0 {
        return None;
    }

    Some((width, height, pixels))
}

fn generate_fallback_icon(size: u32) -> IconBitmap {
    let mut pixels = vec![0u8; (size as usize) * (size as usize) * 4];
    let center = (size as f32) * 0.5;
    let radius = (size as f32) * 0.38;

    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32) + 0.5 - center;
            let dy = (y as f32) + 0.5 - center;
            if dx * dx + dy * dy <= radius * radius {
                let idx = ((y * size + x) * 4) as usize;
                // Soft Windows accent blue-gray (BGRA, alpha 255 -> already premultiplied).
                pixels[idx] = 0xD4; // B
                pixels[idx + 1] = 0x78; // G
                pixels[idx + 2] = 0x00; // R
                pixels[idx + 3] = 0xFF; // A
            }
        }
    }

    IconBitmap {
        width: size,
        height: size,
        premultiplied_bgra: pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_bgra_scales_rgb_by_alpha() {
        let mut pixels = vec![
            200, 100, 50, 128, // ~50% alpha
            255, 128, 64, 0, // fully transparent -> zeroed
            10, 20, 30, 255, // fully opaque -> unchanged
        ];
        premultiply_bgra_in_place(&mut pixels);

        assert_eq!(&pixels[0..4], &[100, 50, 25, 128]);
        assert_eq!(&pixels[4..8], &[0, 0, 0, 0]);
        assert_eq!(&pixels[8..12], &[10, 20, 30, 255]);
    }

    #[test]
    fn parse_resource_path_handles_at_prefix_negative_index_and_env_vars() {
        let spec = parse_resource_path(r"@%SystemRoot%\System32\AudioSrv.Dll,-203").unwrap();
        assert_eq!(spec.index, -203);
        assert!(spec.path.ends_with(r"\System32\AudioSrv.Dll"));
        assert!(!spec.path.contains("%SystemRoot%"));

        let simple = parse_resource_path(r"C:\Tools\app.dll,5").unwrap();
        assert_eq!(simple.path, r"C:\Tools\app.dll");
        assert_eq!(simple.index, 5);

        let no_idx = parse_resource_path(r"C:\Tools\app.exe").unwrap();
        assert_eq!(no_idx.path, r"C:\Tools\app.exe");
        assert_eq!(no_idx.index, 0);

        assert!(parse_resource_path("   ").is_none());
        assert!(parse_resource_path(r"C:\Tools\app.dll,notanumber").is_none());
    }

    #[test]
    fn expand_env_vars_preserves_unknown_variables() {
        let untouched = expand_env_vars(r"C:\%DEFINITELY_NOT_SET_XYZ_12345%\foo.dll");
        assert_eq!(untouched, r"C:\%DEFINITELY_NOT_SET_XYZ_12345%\foo.dll");
    }

    #[test]
    fn resolver_caches_default_app_icon() {
        let mut resolver = IconResolver::new();
        assert_eq!(resolver.cache_len(), 0);
        let first = resolver.resolve(&IconKey::DefaultApp).unwrap();
        assert_eq!(resolver.cache_len(), 1);
        assert!(first.width > 0 && first.height > 0);
        assert_eq!(
            first.premultiplied_bgra.len(),
            (first.width * first.height * 4) as usize
        );

        let second = resolver.resolve(&IconKey::DefaultApp).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        resolver.clear_cache();
        assert_eq!(resolver.cache_len(), 0);
    }
}
