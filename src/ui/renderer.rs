//! Direct3D11 + DXGI + DirectComposition + Direct2D + DirectWrite rendering pipeline.

use std::collections::HashMap;

use thiserror::Error;
use tracing::{debug, warn};
use windows::core::{Interface, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory,
    ID2D1Factory1, ID2D1PathGeometry, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::domain::{FlyoutState, IconKey, SliderTarget, Volume};
use crate::ui::layout::{DeviceSectionLayout, FlyoutLayout, HitTarget, RectDip, SessionRowLayout};
use crate::ui::theme::{ColorF, UiMetrics, UiTheme};

/// Premultiplied 32-bit BGRA icon bitmap passed from the host to the Direct2D renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiIconBitmap {
    pub width: u32,
    pub height: u32,
    pub premultiplied_bgra: Vec<u8>,
}

/// Errors produced by the Direct2D / Win32 UI subsystem.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("Windows API error: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("invalid window handle")]
    InvalidWindowHandle,
    #[error("graphics device lost and recovery failed")]
    DeviceLost,
}

pub type UiResult<T> = Result<T, UiError>;

/// Per-frame interaction context passed into `FlyoutRenderer::render`.
pub struct RenderContext<'a> {
    pub layout: &'a FlyoutLayout,
    pub state: &'a FlyoutState,
    pub theme: &'a UiTheme,
    pub hover: &'a HitTarget,
}

struct TextFormats {
    title: IDWriteTextFormat,
    device: IDWriteTextFormat,
    session: IDWriteTextFormat,
    percent: IDWriteTextFormat,
    badge: IDWriteTextFormat,
    empty: IDWriteTextFormat,
}

struct GraphicsResources {
    _d3d_device: ID3D11Device,
    _d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    _dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    swap_chain: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    round_stroke: ID2D1StrokeStyle,
}

/// Direct2D + DirectWrite + DirectComposition renderer bound to a single flyout `HWND`.
pub struct FlyoutRenderer {
    hwnd: HWND,
    d2d_factory: ID2D1Factory1,
    _dwrite_factory: IDWriteFactory,
    formats: TextFormats,
    gfx: GraphicsResources,
    width_px: u32,
    height_px: u32,
    dpi: f32,
    icon_cache: HashMap<IconKey, Option<ID2D1Bitmap>>,
}

impl FlyoutRenderer {
    /// Creates the Direct2D / DirectWrite / DirectComposition rendering pipeline for `hwnd`.
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> UiResult<Self> {
        if hwnd.0.is_null() {
            return Err(UiError::InvalidWindowHandle);
        }

        let width_px = width_px.max(1);
        let height_px = height_px.max(1);
        let dpi = dpi.max(96.0);

        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let formats = create_text_formats(&dwrite_factory)?;
        let gfx = create_graphics_resources(&d2d_factory, hwnd, width_px, height_px, dpi)?;

        Ok(Self {
            hwnd,
            d2d_factory,
            _dwrite_factory: dwrite_factory,
            formats,
            gfx,
            width_px,
            height_px,
            dpi,
            icon_cache: HashMap::new(),
        })
    }

    /// Updates the swap chain backbuffer size and DPI scaling when the flyout resizes or moves
    /// across monitors.
    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: f32) -> UiResult<()> {
        let width_px = width_px.max(1);
        let height_px = height_px.max(1);
        let dpi = dpi.max(96.0);

        let size_changed = self.width_px != width_px || self.height_px != height_px;
        let dpi_changed = (self.dpi - dpi).abs() > 0.01;
        if !size_changed && !dpi_changed {
            return Ok(());
        }

        self.width_px = width_px;
        self.height_px = height_px;
        self.dpi = dpi;

        if let Err(err) = self.resize_swap_chain_buffers() {
            if is_device_lost(&err) {
                warn!("SwapChain resize hit device-lost ({err}); recreating graphics pipeline");
                self.recreate_device_resources()?;
            } else {
                return Err(err);
            }
        }
        Ok(())
    }

    /// Clears the GPU icon bitmap cache (e.g., on theme/DPI change or explicit invalidation).
    pub fn clear_icon_cache(&mut self) {
        self.icon_cache.clear();
    }

    /// Renders a complete frame and presents it via DirectComposition.
    /// Automatically recovers once from `DXGI_ERROR_DEVICE_REMOVED` / `D2DERR_RECREATE_TARGET`.
    pub fn render<F>(&mut self, ctx: &RenderContext<'_>, mut icon_lookup: F) -> UiResult<()>
    where
        F: FnMut(&IconKey) -> Option<UiIconBitmap>,
    {
        match self.render_once(ctx, &mut icon_lookup) {
            Ok(()) => Ok(()),
            Err(err) if is_device_lost(&err) => {
                warn!("Device lost during render ({err}); recreating graphics resources");
                self.recreate_device_resources()?;
                self.render_once(ctx, &mut icon_lookup)
                    .map_err(|_| UiError::DeviceLost)
            }
            Err(err) => Err(err),
        }
    }

    fn resize_swap_chain_buffers(&mut self) -> UiResult<()> {
        unsafe {
            self.gfx.d2d_context.SetTarget(None);
            self.gfx.target_bitmap = None;
            self.gfx.swap_chain.ResizeBuffers(
                2,
                self.width_px,
                self.height_px,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            let target =
                bind_swap_chain_target(&self.gfx.d2d_context, &self.gfx.swap_chain, self.dpi)?;
            self.gfx.target_bitmap = Some(target);
            self.gfx.d2d_context.SetDpi(self.dpi, self.dpi);
        }
        Ok(())
    }

    fn recreate_device_resources(&mut self) -> UiResult<()> {
        self.icon_cache.clear();
        self.gfx = create_graphics_resources(
            &self.d2d_factory,
            self.hwnd,
            self.width_px,
            self.height_px,
            self.dpi,
        )?;
        debug!("Recreated Direct2D/DirectComposition graphics resources");
        Ok(())
    }

    fn render_once<F>(&mut self, ctx: &RenderContext<'_>, icon_lookup: &mut F) -> UiResult<()>
    where
        F: FnMut(&IconKey) -> Option<UiIconBitmap>,
    {
        // Pre-populate any missing icon bitmaps before BeginDraw so cache borrows stay clean.
        for device in &ctx.layout.devices {
            for session in &device.sessions {
                if !self.icon_cache.contains_key(&session.icon_key) {
                    let bmp = icon_lookup(&session.icon_key)
                        .and_then(|raw| self.upload_icon_bitmap(&raw).ok());
                    self.icon_cache.insert(session.icon_key.clone(), bmp);
                }
            }
        }

        let dc = &self.gfx.d2d_context;
        let theme = ctx.theme;
        let layout = ctx.layout;
        let scroll = ctx.state.scroll_offset();

        unsafe {
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(Some(&theme.panel_tint.to_d2d()));

            // 1. Pinned top header.
            self.draw_header(ctx)?;

            // 2. Scrollable viewport clipped below header.
            let clip_rect = to_d2d_rect(layout.viewport_rect);
            dc.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            dc.SetTransform(&Matrix3x2::translation(0.0, -scroll));

            if let Some(empty_rect) = layout.empty_state_rect {
                self.draw_empty_state(empty_rect, theme)?;
            } else {
                for device in &layout.devices {
                    self.draw_device_section(device, ctx)?;
                }
            }

            dc.SetTransform(&Matrix3x2::identity());
            dc.PopAxisAlignedClip();

            // 3. Subtle overlay scrollbar when content overflows.
            if layout.max_scroll_dip > 0.0 {
                self.draw_scrollbar(layout, scroll, theme)?;
            }

            dc.EndDraw(None, None)?;
            self.gfx.swap_chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }

        Ok(())
    }

    fn upload_icon_bitmap(&self, raw: &UiIconBitmap) -> UiResult<ID2D1Bitmap> {
        let expected_len = (raw.width as usize)
            .saturating_mul(raw.height as usize)
            .saturating_mul(4);
        if raw.width == 0 || raw.height == 0 || raw.premultiplied_bgra.len() < expected_len {
            return Err(UiError::InvalidWindowHandle);
        }

        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };

        let bmp1: ID2D1Bitmap1 = unsafe {
            self.gfx.d2d_context.CreateBitmap(
                D2D_SIZE_U {
                    width: raw.width,
                    height: raw.height,
                },
                Some(raw.premultiplied_bgra.as_ptr().cast()),
                raw.width * 4,
                &props,
            )?
        };
        Ok(bmp1.cast()?)
    }

    fn draw_header(&self, ctx: &RenderContext<'_>) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let header = &ctx.layout.header;
        let theme = ctx.theme;

        let title_brush = self.brush(theme.text_primary)?;
        draw_text(
            dc,
            "Volume Mixer",
            &self.formats.title,
            header.title_rect,
            &title_brush,
        );

        if let Some(btn) = header.expand_button {
            if matches!(ctx.hover, HitTarget::ExpandToggle) {
                let hover_brush = self.brush(theme.card_hover)?;
                fill_rounded_rect(dc, btn, UiMetrics::CARD_CORNER_RADIUS_DIP, &hover_brush);
            }
            let icon_brush = self.brush(theme.text_primary)?;
            self.draw_chevron(btn, header.expanded, &icon_brush);
        }

        // Subtle separator line below header.
        let div_brush = self.brush(theme.divider)?;
        let y = header.rect.bottom - 0.5;
        unsafe {
            dc.DrawLine(
                D2D_POINT_2F {
                    x: UiMetrics::OUTER_PADDING_DIP,
                    y,
                },
                D2D_POINT_2F {
                    x: ctx.layout.width_dip - UiMetrics::OUTER_PADDING_DIP,
                    y,
                },
                &div_brush,
                1.0,
                None,
            );
        }
        Ok(())
    }

    fn draw_empty_state(&self, rect: RectDip, theme: &UiTheme) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let card_brush = self.brush(theme.card_bg)?;
        fill_rounded_rect(dc, rect, UiMetrics::CARD_CORNER_RADIUS_DIP, &card_brush);

        let text_brush = self.brush(theme.text_secondary)?;
        let padded = RectDip::new(
            rect.left + 16.0,
            rect.top + 8.0,
            rect.right - 16.0,
            rect.bottom - 8.0,
        );
        draw_text(
            dc,
            "No active audio output devices found.",
            &self.formats.empty,
            padded,
            &text_brush,
        );
        Ok(())
    }

    fn draw_device_section(
        &self,
        device: &DeviceSectionLayout,
        ctx: &RenderContext<'_>,
    ) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let theme = ctx.theme;

        // Device header background (default highlight or hover highlight for switching default).
        let is_header_hovered = matches!(
            ctx.hover,
            HitTarget::DeviceHeader(id) if id == &device.device_id
        );
        if is_header_hovered && !device.is_default {
            let hover_brush = self.brush(theme.card_hover)?;
            fill_rounded_rect(
                dc,
                device.header_rect,
                UiMetrics::CARD_CORNER_RADIUS_DIP,
                &hover_brush,
            );
        } else if device.is_default {
            let highlight_brush = self.brush(theme.default_device_highlight)?;
            fill_rounded_rect(
                dc,
                device.header_rect,
                UiMetrics::CARD_CORNER_RADIUS_DIP,
                &highlight_brush,
            );
        }

        // Device name.
        let primary_brush = self.brush(theme.text_primary)?;
        let secondary_brush = self.brush(theme.text_secondary)?;
        draw_text(
            dc,
            &device.device_name,
            &self.formats.device,
            device.name_rect,
            &primary_brush,
        );

        // Optional "Default" pill badge.
        if let Some(badge_rect) = device.default_badge_rect {
            let badge_bg = self.brush(theme.default_badge_bg)?;
            let badge_fg = self.brush(theme.default_badge_text)?;
            fill_rounded_rect(dc, badge_rect, badge_rect.height() * 0.5, &badge_bg);
            draw_text(dc, "Default", &self.formats.badge, badge_rect, &badge_fg);
        }

        // Master volume percentage.
        let pct_text = format!("{}", device.volume);
        draw_text(
            dc,
            &pct_text,
            &self.formats.percent,
            device.percent_rect,
            if device.muted {
                &secondary_brush
            } else {
                &primary_brush
            },
        );

        // Master mute button.
        let target = SliderTarget::Device(device.device_id.clone());
        let mute_hovered = matches!(ctx.hover, HitTarget::MuteButton(t) if t == &target);
        if mute_hovered {
            let hover_brush = self.brush(theme.card_hover)?;
            fill_rounded_rect(
                dc,
                device.mute_button_rect,
                UiMetrics::CARD_CORNER_RADIUS_DIP,
                &hover_brush,
            );
        }
        self.draw_speaker_glyph(device.mute_button_rect, device.volume, device.muted, theme)?;

        // Master Fluent slider.
        let slider_active = ctx.state.is_dragging(&target)
            || matches!(ctx.hover, HitTarget::SliderTrack { target: t, .. } if t == &target);
        self.draw_slider(
            device.slider_track_rect,
            device.volume,
            device.muted,
            slider_active,
            theme,
        )?;

        // Sessions.
        for session in &device.sessions {
            self.draw_session_row(session, ctx)?;
        }

        // Optional divider between expanded devices.
        if let Some(div) = device.divider_rect {
            let div_brush = self.brush(theme.divider)?;
            unsafe {
                dc.FillRectangle(&to_d2d_rect(div), &div_brush);
            }
        }

        Ok(())
    }

    fn draw_session_row(
        &self,
        session: &SessionRowLayout,
        ctx: &RenderContext<'_>,
    ) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let theme = ctx.theme;
        let target = SliderTarget::Session {
            device_id: session.device_id.clone(),
            session_id: session.session_id.clone(),
        };

        // Clickable App icon hover background (clicking the icon toggles mute/unmute).
        let mute_hovered = matches!(ctx.hover, HitTarget::MuteButton(t) if t == &target);
        if mute_hovered {
            let hover_brush = self.brush(theme.card_hover)?;
            fill_rounded_rect(
                dc,
                session.mute_button_rect,
                UiMetrics::CARD_CORNER_RADIUS_DIP,
                &hover_brush,
            );
        }

        // App icon (bitmap from cache, or clean vector fallback), dimmed when muted.
        if let Some(Some(bitmap)) = self.icon_cache.get(&session.icon_key) {
            unsafe {
                ID2D1RenderTarget::DrawBitmap(
                    dc,
                    bitmap,
                    Some(&to_d2d_rect(session.icon_rect)),
                    if session.muted { 0.42 } else { 1.0 },
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        } else {
            self.draw_fallback_app_icon(session.icon_rect, session.is_system_sounds, theme)?;
        }

        // Crisp diagonal mute slash overlay over the App icon when muted.
        if session.muted {
            self.draw_icon_mute_slash(session.icon_rect, theme)?;
        }

        // Session display name & percentage.
        let name_brush = self.brush(if session.muted {
            theme.text_secondary
        } else {
            theme.text_primary
        })?;
        let pct_brush = self.brush(theme.text_secondary)?;
        draw_text(
            dc,
            &session.display_name,
            &self.formats.session,
            session.name_rect,
            &name_brush,
        );
        let pct_text = format!("{}", session.volume);
        draw_text(
            dc,
            &pct_text,
            &self.formats.percent,
            session.percent_rect,
            &pct_brush,
        );

        // Session Fluent slider.
        let slider_active = ctx.state.is_dragging(&target)
            || matches!(ctx.hover, HitTarget::SliderTrack { target: t, .. } if t == &target);
        self.draw_slider(
            session.slider_track_rect,
            session.volume,
            session.muted,
            slider_active,
            theme,
        )?;

        Ok(())
    }

    fn draw_slider(
        &self,
        track: RectDip,
        volume: Volume,
        muted: bool,
        active: bool,
        theme: &UiTheme,
    ) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let radius = track.height() * 0.5;
        let track_brush = self.brush(theme.slider_track)?;
        fill_rounded_rect(dc, track, radius, &track_brush);

        let scalar = volume.as_scalar();
        let fill_w = track.width() * scalar;
        let thumb_x = track.left + fill_w;
        let thumb_y = track.center_y();

        if fill_w > 0.5 {
            let fill_color = if muted {
                theme.text_secondary
            } else if active {
                theme.accent_hover
            } else {
                theme.accent
            };
            let fill_brush = self.brush(fill_color)?;
            let fill_rect = RectDip::new(track.left, track.top, thumb_x, track.bottom);
            fill_rounded_rect(dc, fill_rect, radius, &fill_brush);
        }

        // Outer thumb ring.
        let outer_brush = self.brush(theme.slider_thumb_outer)?;
        let outer_ellipse = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: thumb_x,
                y: thumb_y,
            },
            radiusX: UiMetrics::SLIDER_THUMB_RADIUS_DIP,
            radiusY: UiMetrics::SLIDER_THUMB_RADIUS_DIP,
        };
        unsafe {
            dc.FillEllipse(&outer_ellipse, &outer_brush);
        }

        // Inner accent dot.
        let inner_r = if active {
            UiMetrics::SLIDER_THUMB_HOVER_INNER_RADIUS_DIP
        } else {
            UiMetrics::SLIDER_THUMB_INNER_RADIUS_DIP
        };
        let inner_color = if muted {
            theme.muted_indicator
        } else if active {
            theme.accent_hover
        } else {
            theme.slider_thumb_inner
        };
        let inner_brush = self.brush(inner_color)?;
        let inner_ellipse = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: thumb_x,
                y: thumb_y,
            },
            radiusX: inner_r,
            radiusY: inner_r,
        };
        unsafe {
            dc.FillEllipse(&inner_ellipse, &inner_brush);
        }

        Ok(())
    }

    fn draw_speaker_glyph(
        &self,
        rect: RectDip,
        volume: Volume,
        muted: bool,
        theme: &UiTheme,
    ) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let cx = rect.center_x();
        let cy = rect.center_y();
        let color = if muted {
            theme.muted_indicator
        } else {
            theme.text_primary
        };
        let brush = self.brush(color)?;

        // Speaker body polygon (centered slightly left to leave room for waves or mute X).
        let geo: ID2D1PathGeometry = unsafe { self.d2d_factory.CreatePathGeometry()?.into() };
        unsafe {
            let sink = geo.Open()?;
            sink.BeginFigure(
                D2D_POINT_2F {
                    x: cx - 7.0,
                    y: cy - 2.5,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            sink.AddLine(D2D_POINT_2F {
                x: cx - 4.0,
                y: cy - 2.5,
            });
            sink.AddLine(D2D_POINT_2F {
                x: cx - 0.5,
                y: cy - 5.5,
            });
            sink.AddLine(D2D_POINT_2F {
                x: cx - 0.5,
                y: cy + 5.5,
            });
            sink.AddLine(D2D_POINT_2F {
                x: cx - 4.0,
                y: cy + 2.5,
            });
            sink.AddLine(D2D_POINT_2F {
                x: cx - 7.0,
                y: cy + 2.5,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            dc.FillGeometry(&geo, &brush, None);
        }

        let stroke = &self.gfx.round_stroke;
        if muted {
            // Crisp X mark next to speaker cone.
            unsafe {
                dc.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 2.0,
                        y: cy - 3.0,
                    },
                    D2D_POINT_2F {
                        x: cx + 7.5,
                        y: cy + 2.5,
                    },
                    &brush,
                    1.6,
                    stroke,
                );
                dc.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 7.5,
                        y: cy - 3.0,
                    },
                    D2D_POINT_2F {
                        x: cx + 2.0,
                        y: cy + 2.5,
                    },
                    &brush,
                    1.6,
                    stroke,
                );
            }
        } else {
            let pct = volume.as_percent();
            if pct > 0 {
                // Inner sound wave.
                unsafe {
                    dc.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 2.5,
                            y: cy - 2.5,
                        },
                        D2D_POINT_2F { x: cx + 3.2, y: cy },
                        &brush,
                        1.4,
                        stroke,
                    );
                    dc.DrawLine(
                        D2D_POINT_2F { x: cx + 3.2, y: cy },
                        D2D_POINT_2F {
                            x: cx + 2.5,
                            y: cy + 2.5,
                        },
                        &brush,
                        1.4,
                        stroke,
                    );
                }
            }
            if pct >= 50 {
                // Outer sound wave.
                unsafe {
                    dc.DrawLine(
                        D2D_POINT_2F {
                            x: cx + 5.2,
                            y: cy - 4.5,
                        },
                        D2D_POINT_2F { x: cx + 6.4, y: cy },
                        &brush,
                        1.4,
                        stroke,
                    );
                    dc.DrawLine(
                        D2D_POINT_2F { x: cx + 6.4, y: cy },
                        D2D_POINT_2F {
                            x: cx + 5.2,
                            y: cy + 4.5,
                        },
                        &brush,
                        1.4,
                        stroke,
                    );
                }
            }
        }

        Ok(())
    }

    fn draw_chevron(&self, rect: RectDip, expanded: bool, brush: &ID2D1SolidColorBrush) {
        let dc = &self.gfx.d2d_context;
        let cx = rect.center_x();
        let cy = rect.center_y();
        let dx = 4.5;
        let dy = 2.5;
        let (left_y, tip_y, right_y) = if expanded {
            (cy + dy, cy - dy, cy + dy)
        } else {
            (cy - dy, cy + dy, cy - dy)
        };
        unsafe {
            dc.DrawLine(
                D2D_POINT_2F {
                    x: cx - dx,
                    y: left_y,
                },
                D2D_POINT_2F { x: cx, y: tip_y },
                brush,
                1.6,
                &self.gfx.round_stroke,
            );
            dc.DrawLine(
                D2D_POINT_2F { x: cx, y: tip_y },
                D2D_POINT_2F {
                    x: cx + dx,
                    y: right_y,
                },
                brush,
                1.6,
                &self.gfx.round_stroke,
            );
        }
    }

    fn draw_fallback_app_icon(
        &self,
        rect: RectDip,
        is_system_sounds: bool,
        theme: &UiTheme,
    ) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let bg = self.brush(theme.card_bg)?;
        fill_rounded_rect(dc, rect, 5.0, &bg);
        let fg = self.brush(if is_system_sounds {
            theme.accent
        } else {
            theme.text_secondary
        })?;
        let ellipse = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: rect.center_x(),
                y: rect.center_y(),
            },
            radiusX: 5.0,
            radiusY: 5.0,
        };
        unsafe {
            dc.DrawEllipse(&ellipse, &fg, 1.5, None);
        }
        Ok(())
    }

    fn draw_icon_mute_slash(&self, rect: RectDip, theme: &UiTheme) -> UiResult<()> {
        let dc = &self.gfx.d2d_context;
        let inset = 2.5;
        let p0 = D2D_POINT_2F {
            x: rect.left + inset,
            y: rect.top + inset,
        };
        let p1 = D2D_POINT_2F {
            x: rect.right - inset,
            y: rect.bottom - inset,
        };
        let halo_color = if theme.dark {
            ColorF::from_rgb_u8(24, 24, 24, 0.85)
        } else {
            ColorF::from_rgb_u8(248, 248, 248, 0.90)
        };
        let halo_brush = self.brush(halo_color)?;
        let slash_brush = self.brush(theme.muted_indicator)?;
        let stroke = &self.gfx.round_stroke;
        unsafe {
            dc.DrawLine(p0, p1, &halo_brush, 4.0, stroke);
            dc.DrawLine(p0, p1, &slash_brush, 2.0, stroke);
        }
        Ok(())
    }

    fn draw_scrollbar(&self, layout: &FlyoutLayout, scroll: f32, theme: &UiTheme) -> UiResult<()> {
        let vp = layout.viewport_rect;
        if layout.scrollable_content_height_dip <= 0.0 || vp.height() <= 0.0 {
            return Ok(());
        }
        let ratio = (vp.height() / layout.scrollable_content_height_dip).clamp(0.12, 1.0);
        let thumb_h = (vp.height() * ratio).max(24.0);
        let track_travel = (vp.height() - thumb_h - 8.0).max(0.0);
        let progress = (scroll / layout.max_scroll_dip.max(1.0)).clamp(0.0, 1.0);
        let thumb_y = vp.top + 4.0 + track_travel * progress;
        let thumb_x =
            layout.width_dip - UiMetrics::SCROLLBAR_WIDTH_DIP - UiMetrics::SCROLLBAR_MARGIN_DIP;
        let thumb_rect =
            RectDip::from_xywh(thumb_x, thumb_y, UiMetrics::SCROLLBAR_WIDTH_DIP, thumb_h);

        let brush = self.brush(theme.scrollbar_thumb)?;
        fill_rounded_rect(
            &self.gfx.d2d_context,
            thumb_rect,
            UiMetrics::SCROLLBAR_WIDTH_DIP * 0.5,
            &brush,
        );
        Ok(())
    }

    fn brush(&self, color: ColorF) -> UiResult<ID2D1SolidColorBrush> {
        let d2d: D2D1_COLOR_F = color.to_d2d();
        Ok(unsafe { self.gfx.d2d_context.CreateSolidColorBrush(&d2d, None)? })
    }
}

fn create_graphics_resources(
    d2d_factory: &ID2D1Factory1,
    hwnd: HWND,
    width_px: u32,
    height_px: u32,
    dpi: f32,
) -> UiResult<GraphicsResources> {
    let d3d_device = create_d3d11_device()?;
    let dxgi_device: IDXGIDevice = d3d_device.cast()?;

    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
    let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };

    let dxgi_factory: IDXGIFactory2 = unsafe { dxgi_device.GetAdapter()?.GetParent()? };
    let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width_px,
        Height: height_px,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    let swap_chain =
        unsafe { dxgi_factory.CreateSwapChainForComposition(&dxgi_device, &swap_desc, None)? };

    let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
    let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
    let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
    unsafe {
        dcomp_visual.SetContent(&swap_chain)?;
        dcomp_target.SetRoot(&dcomp_visual)?;
        dcomp_device.Commit()?;
    }

    let target_bitmap = bind_swap_chain_target(&d2d_context, &swap_chain, dpi)?;
    unsafe {
        d2d_context.SetDpi(dpi, dpi);
    }

    let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        ..Default::default()
    };
    let round_stroke =
        unsafe { ID2D1Factory::CreateStrokeStyle(d2d_factory, &stroke_props, None)? };

    Ok(GraphicsResources {
        _d3d_device: d3d_device,
        _d2d_device: d2d_device,
        d2d_context,
        _dcomp_device: dcomp_device,
        _dcomp_target: dcomp_target,
        _dcomp_visual: dcomp_visual,
        swap_chain,
        target_bitmap: Some(target_bitmap),
        round_stroke,
    })
}

fn create_d3d11_device() -> UiResult<ID3D11Device> {
    let feature_levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];

    for driver_type in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Option<ID3D11Device> = None;
        let result = unsafe {
            D3D11CreateDevice(
                None,
                driver_type,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        if let (Ok(()), Some(dev)) = (result, device) {
            return Ok(dev);
        }
    }

    Err(UiError::DeviceLost)
}

fn bind_swap_chain_target(
    d2d_context: &ID2D1DeviceContext,
    swap_chain: &IDXGISwapChain1,
    dpi: f32,
) -> UiResult<ID2D1Bitmap1> {
    let surface: IDXGISurface = unsafe { swap_chain.GetBuffer(0)? };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let bitmap = unsafe { d2d_context.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
    unsafe {
        d2d_context.SetTarget(&bitmap);
    }
    Ok(bitmap)
}

fn create_text_formats(dwrite: &IDWriteFactory) -> UiResult<TextFormats> {
    Ok(TextFormats {
        title: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_TITLE_DIP,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
        )?,
        device: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_DEVICE_DIP,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
        )?,
        session: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_SESSION_DIP,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            false,
        )?,
        percent: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_PERCENT_DIP,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            false,
        )?,
        badge: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_BADGE_DIP,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            false,
        )?,
        empty: make_text_format(
            dwrite,
            UiMetrics::FONT_SIZE_EMPTY_DIP,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            true,
        )?,
    })
}

fn make_text_format(
    dwrite: &IDWriteFactory,
    font_size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    alignment: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    wrap: bool,
) -> UiResult<IDWriteTextFormat> {
    let family = HSTRING::from(UiMetrics::FONT_FAMILY);
    let locale = HSTRING::from("en-US");
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            &family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font_size,
            &locale,
        )?
    };
    unsafe {
        fmt.SetTextAlignment(alignment)?;
        fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        })?;
        if !wrap {
            let ellipsis = dwrite.CreateEllipsisTrimmingSign(&fmt)?;
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            fmt.SetTrimming(&trimming, &ellipsis)?;
        }
    }
    Ok(fmt)
}

fn to_d2d_rect(r: RectDip) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn fill_rounded_rect(
    dc: &ID2D1DeviceContext,
    rect: RectDip,
    radius: f32,
    brush: &ID2D1SolidColorBrush,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: to_d2d_rect(rect),
        radiusX: radius,
        radiusY: radius,
    };
    unsafe {
        dc.FillRoundedRectangle(&rr, brush);
    }
}

fn draw_text(
    dc: &ID2D1DeviceContext,
    text: &str,
    format: &IDWriteTextFormat,
    rect: RectDip,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let d2d_rect = to_d2d_rect(rect);
    unsafe {
        dc.DrawText(
            &wide,
            format,
            &d2d_rect,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

fn is_device_lost(err: &UiError) -> bool {
    match err {
        UiError::DeviceLost => true,
        UiError::Windows(win_err) => {
            let code = win_err.code();
            code == DXGI_ERROR_DEVICE_REMOVED
                || code == DXGI_ERROR_DEVICE_RESET
                || code == D2DERR_RECREATE_TARGET
        }
        UiError::InvalidWindowHandle => false,
    }
}
