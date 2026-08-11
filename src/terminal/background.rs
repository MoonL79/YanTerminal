//! Background synthesis: the theme background color and an optional background
//! image, each with its own opacity.
//!
//! The solid fill is drawn at `alpha` (`config.opacity / 100`); the image is
//! drawn at `image_alpha` (`config.image_opacity / 100`). When
//! `image_opacity` is unset it falls back to `opacity`, so a config that only
//! sets one opacity keeps the historical "one opacity for both" look until the
//! image is tuned separately. Terminal text and the cursor are drawn afterwards
//! by the renderer at full opacity. No frosted-glass blur is applied.
//!
//! Images are decoded with Windows Imaging Component (WIC) into a
//! `32bpp PBGRA` bitmap (`[`load_image`]`), which the Direct2D device context
//! can draw directly with `DrawBitmap`. Three fit modes are supported (see
//! [`crate::config::model::Fit`]):
//!
//! * `cover`   — scale the image to fill the surface, cropping the overflow so
//!   the aspect ratio is preserved;
//! * `stretch` — stretch the image to the full surface, ignoring aspect ratio;
//! * `tile`    — repeat the image at its native pixel size.
//!
//! The Direct2D device context runs at 96 DPI (the renderer keeps DIPs ==
//! physical pixels), so the bitmap's pixel size is used directly for the
//! cover/tile arithmetic.

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_INTERPOLATION_MODE_LINEAR, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory2, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::core::HSTRING;

use crate::config::model::{Background, Fit, Rgb};

/// The composited background: a solid color fill plus an optional image, both
/// drawn at [`Self::alpha`] (the unified opacity).
pub struct BackgroundLayer {
    /// Base color (the theme background). The renderer refreshes this when the
    /// theme changes via [`crate::terminal::renderer::Renderer::update_theme`].
    pub color: Rgb,
    /// Opacity in `0.0..=1.0` for the solid fill, derived from
    /// `config::Background::opacity` (0-100).
    pub alpha: f32,
    /// Opacity in `0.0..=1.0` for the image, derived from
    /// `config::Background::image_opacity` (0-100), falling back to `alpha`
    /// when unset. Text stays opaque.
    pub image_alpha: f32,
    /// Optional background image decoded to a Direct2D bitmap.
    pub image: Option<ID2D1Bitmap1>,
    /// How the image is fit into the terminal surface.
    pub fit: Fit,
}

impl BackgroundLayer {
    /// Build the layer from the config background + theme background, decoding
    /// the image immediately (the Direct2D context is required to create the
    /// bitmap from the WIC source).
    pub fn load(bg: &Background, theme_bg: Rgb, ctx: &ID2D1DeviceContext) -> BackgroundLayer {
        let alpha = (bg.opacity as f32 / 100.0).clamp(0.0, 1.0);
        let image_alpha = (bg.image_opacity.unwrap_or(bg.opacity) as f32 / 100.0).clamp(0.0, 1.0);
        let image = bg.image.as_deref().and_then(|path| load_image(path, ctx));
        if bg.image.is_some() && image.is_none() {
            log::warn!("background image {:?} failed to load; falling back to solid color", bg.image);
        }
        BackgroundLayer { color: theme_bg, alpha, image_alpha, image, fit: bg.image_fit }
    }

    /// Draw the background for the current frame: the solid fill at
    /// [`Self::alpha`] and then the image at [`Self::image_alpha`]. Text / the
    /// cursor drawn afterwards by the renderer are unaffected (drawn fully
    /// opaque on top).
    pub fn draw(&self, ctx: &ID2D1DeviceContext, size: (f32, f32)) {
        let (w, h) = size;
        if w <= 0.0 || h <= 0.0 {
            return;
        }

        // Solid fill at the fill alpha. The frame was cleared to transparent
        // first, so this fill is what lets the desktop show through at
        // `alpha < 1.0`.
        let color = D2D1_COLOR_F {
            r: self.color.r as f32 / 255.0,
            g: self.color.g as f32 / 255.0,
            b: self.color.b as f32 / 255.0,
            a: self.alpha,
        };
        if let Ok(brush) = unsafe { ctx.CreateSolidColorBrush(&color, None) } {
            let rect = D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h };
            let _ = unsafe { ctx.FillRectangle(&rect, &brush) };
        }

        // Image on top of the fill, at its own alpha.
        if let Some(image) = &self.image {
            draw_image(ctx, image, self.fit, size, self.image_alpha);
        }
    }
}

/// Decode `path` into a `ID2D1Bitmap1` via WIC (32bpp PBGRA).
///
/// Returns `None` on any failure (missing file, unsupported format, device
/// rejecting the pixel format); the caller falls back to the solid fill.
pub fn load_image(path: &str, ctx: &ID2D1DeviceContext) -> Option<ID2D1Bitmap1> {
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER) }
            .ok()?;
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .ok()?;
    let frame = unsafe { decoder.GetFrame(0) }.ok()?;
    // Convert to premultiplied BGRA so Direct2D can draw it directly.
    let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
    unsafe {
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
    }
    unsafe { ctx.CreateBitmapFromWicBitmap(&converter, None) }.ok()
}

/// Draw `image` into the `tw x th` surface according to `fit`, at `alpha`.
fn draw_image(
    ctx: &ID2D1DeviceContext,
    image: &ID2D1Bitmap1,
    fit: Fit,
    (tw, th): (f32, f32),
    alpha: f32,
) {
    // Native pixel size of the decoded image (DIPs == pixels at 96 DPI).
    let px = unsafe { image.GetPixelSize() };
    let (iw, ih) = (px.width as f32, px.height as f32);
    if iw <= 0.0 || ih <= 0.0 {
        return;
    }

    let full_rect = D2D_RECT_F { left: 0.0, top: 0.0, right: tw, bottom: th };

    match fit {
        Fit::Stretch => {
            let _ = unsafe {
                ctx.DrawBitmap(
                    image,
                    Some(&full_rect),
                    alpha,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                )
            };
        }
        Fit::Cover => {
            // Scale so the image covers the whole surface, then crop the
            // overflow centered. The source rect is in the bitmap's pixel
            // space; the destination is the whole surface.
            let scale = (tw / iw).max(th / ih);
            let sw = tw / scale;
            let sh = th / scale;
            let src = D2D_RECT_F {
                left: (iw - sw) / 2.0,
                top: (ih - sh) / 2.0,
                right: (iw - sw) / 2.0 + sw,
                bottom: (ih - sh) / 2.0 + sh,
            };
            let _ = unsafe {
                ctx.DrawBitmap(
                    image,
                    Some(&full_rect),
                    alpha,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&src),
                    None,
                )
            };
        }
        Fit::Tile => {
            // Repeat the image at its native size across the surface.
            let mut y = 0.0f32;
            while y < th {
                let mut x = 0.0f32;
                while x < tw {
                    let dst = D2D_RECT_F { left: x, top: y, right: x + iw, bottom: y + ih };
                    let _ = unsafe {
                        ctx.DrawBitmap(
                            image,
                            Some(&dst),
                            alpha,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        )
                    };
                    x += iw;
                }
                y += ih;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_maps_to_alpha() {
        // `load` needs a real D2D context; instead verify the alpha derivation
        // the layer uses through the opacity/100 formula.
        assert_eq!((60u8 as f32 / 100.0).clamp(0.0, 1.0), 0.6);
        assert_eq!((0u8 as f32 / 100.0).clamp(0.0, 1.0), 0.0);
        assert_eq!((100u8 as f32 / 100.0).clamp(0.0, 1.0), 1.0);
    }

    #[test]
    fn default_background_has_opaque_alpha() {
        let bg = Background::default();
        let alpha = (bg.opacity as f32 / 100.0).clamp(0.0, 1.0);
        assert_eq!(alpha, 1.0);
        assert_eq!(bg.image, None);
        // The image falls back to the fill opacity until tuned separately.
        let image_alpha = (bg.image_opacity.unwrap_or(bg.opacity) as f32 / 100.0).clamp(0.0, 1.0);
        assert_eq!(image_alpha, 1.0);
    }

    #[test]
    fn image_alpha_falls_back_to_opacity_unless_set() {
        // Without image_opacity the image renders at the fill opacity — the
        // historical "one opacity for both" look.
        let bg = Background { opacity: 40, image: None, image_opacity: None, image_fit: Fit::Cover };
        assert_eq!((bg.image_opacity.unwrap_or(bg.opacity) as f32 / 100.0), 0.4);
        // Once tuned, the image gets its own alpha independently of the fill.
        let bg = Background { opacity: 40, image: None, image_opacity: Some(75), image_fit: Fit::Cover };
        assert_eq!((bg.image_opacity.unwrap_or(bg.opacity) as f32 / 100.0), 0.75);
    }
}
