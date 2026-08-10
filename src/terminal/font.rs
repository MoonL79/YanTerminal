//! DirectWrite font engine and cell-metrics measurement.
//!
//! [`FontEngine`] creates the DirectWrite / Direct2D factories, builds an
//! [`IDWriteTextFormat`] for the configured font, and measures the font's cell
//! geometry into a [`TextMetrics`] that the renderer (Task 7) consumes to lay
//! out the terminal grid:
//!
//! * `cell_width`  — advance width of an "M" glyph (the monospace column width)
//! * `cell_height` — line height, `ascent + descent` scaled to the point size
//! * `baseline`    — distance from the top of the cell to the alphabetic baseline
//!
//! Cell height / baseline use the resolved font face's design metrics (the
//! accurate path). When the face cannot be resolved — e.g. the family name is
//! not in the system collection — a documented heuristic (layout height × 1.2,
//! baseline ≈ 0.8 × height) is used instead, so a missing face degrades to
//! approximate metrics rather than failing font creation.

use std::io;

use windows::core::{BOOL, HSTRING};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_FACTORY_TYPE_SINGLE_THREADED, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_TEXT_METRICS, IDWriteFactory, IDWriteFont, IDWriteFontCollection, IDWriteFontFace,
    IDWriteFontFamily, IDWriteTextFormat, IDWriteTextLayout,
};

use crate::config::model::Font;

/// Cell geometry of the configured font face, in device pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    /// Advance width of an "M" — the width of one grid column.
    pub cell_width: f32,
    /// Line height (ascent + descent) scaled to the font point size.
    pub cell_height: f32,
    /// Distance from the top of the cell to the alphabetic baseline.
    pub baseline: f32,
}

/// A DirectWrite engine for the configured font.
///
/// Owns the DirectWrite and Direct2D factories plus the cached
/// [`IDWriteTextFormat`]; [`Self::metrics`] is the load-bearing field the
/// renderer reads to size the terminal grid.
///
/// The factory / format fields are the interface contract consumed by the
/// renderer (Task 7); the binary crate's dead-code lint cannot see that yet,
/// so they are suppressed until then.
#[allow(dead_code)]
pub struct FontEngine {
    pub factory: IDWriteFactory,
    pub d2d_factory: ID2D1Factory,
    pub text_format: IDWriteTextFormat,
    pub metrics: TextMetrics,
}

/// `#[allow(dead_code)]`: `new`/`measure`/`cell_for` are the Task 6 interface
/// contract; the binary crate's dead-code lint cannot see Task 7's consumers.
#[allow(dead_code)]
impl FontEngine {
    /// Create both factories and a text format for `font`, then measure its
    /// cells.
    ///
    /// Neither `DWriteCreateFactory` nor `D2D1CreateFactory` requires the
    /// calling thread to be COM-initialized, so this works on a bare test
    /// thread with no `CoInitializeEx`.
    pub fn new(font: &Font) -> io::Result<FontEngine> {
        let factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.map_err(to_io)?;
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.map_err(to_io)?;
        let text_format = create_text_format(&factory, font)?;
        let metrics = measure_with_format(font, &factory, &text_format)?;
        Ok(FontEngine { factory, d2d_factory, text_format, metrics })
    }

    /// Measure a font's cell metrics using an existing DirectWrite factory.
    ///
    /// Creates a temporary [`IDWriteTextFormat`] for `font`. Exposed for callers
    /// (Task 7) that want metrics for a font without keeping a full
    /// [`FontEngine`].
    pub fn measure(font: &Font, factory: &IDWriteFactory) -> io::Result<TextMetrics> {
        let format = create_text_format(factory, font)?;
        measure_with_format(font, factory, &format)
    }

    /// Number of grid cells a glyph of width `glyph_w` occupies.
    ///
    /// Reserved hook for wide-character handling: a glyph wider than one cell
    /// (e.g. CJK full-width) reports ≥ 2. Always at least 1.
    pub fn cell_for(&self, glyph_w: f32) -> f32 {
        if self.metrics.cell_width <= 0.0 {
            1.0
        } else {
            (glyph_w / self.metrics.cell_width).ceil().max(1.0)
        }
    }
}

/// Build a text format + cell metrics for the tab-bar font from an existing
/// DirectWrite factory (the terminal engine's shared one — no second factory
/// is needed, [`IDWriteTextFormat`] keeps its own reference alive).
///
/// The tab bar has its OWN font, independent of the terminal font, so it needs
/// its own format + measured line height even though it shares the factory.
pub fn tab_font_engine(
    font: &Font,
    factory: &IDWriteFactory,
) -> io::Result<(IDWriteTextFormat, TextMetrics)> {
    let format = create_text_format(factory, font)?;
    let metrics = measure_with_format(font, factory, &format)?;
    Ok((format, metrics))
}

/// Create an [`IDWriteTextFormat`] for the given font using the system font
/// collection.
fn create_text_format(factory: &IDWriteFactory, font: &Font) -> io::Result<IDWriteTextFormat> {
    let family = HSTRING::from(&font.family);
    let locale = HSTRING::from("en-us");
    unsafe {
        factory
            .CreateTextFormat(
                &family,
                None,
                DWRITE_FONT_WEIGHT(font.weight as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font.size,
                &locale,
            )
            .map_err(to_io)
    }
}

/// Measure `font`'s cell geometry. `format` must already have been created for
/// `font` (via [`create_text_format`]).
fn measure_with_format(
    font: &Font,
    factory: &IDWriteFactory,
    format: &IDWriteTextFormat,
) -> io::Result<TextMetrics> {
    // Layout a single "M" and read its advance width: for a monospace terminal
    // face this is the width of one grid column.
    let text: Vec<u16> = "M".encode_utf16().collect();
    let layout: IDWriteTextLayout =
        unsafe { factory.CreateTextLayout(&text, format, f32::MAX, f32::MAX) }.map_err(to_io)?;
    let mut layout_metrics = DWRITE_TEXT_METRICS::default();
    unsafe { layout.GetMetrics(&mut layout_metrics) }.map_err(to_io)?;
    let cell_width = layout_metrics.width;

    match font_face_metrics(font, format) {
        // Accurate path: ascent + descent scaled from design units.
        Some((cell_height, baseline)) => {
            Ok(TextMetrics { cell_width, cell_height, baseline })
        }
        // Documented fallback: scale the single-line layout height.
        None => {
            let h = layout_metrics.height;
            Ok(TextMetrics {
                cell_width,
                cell_height: h * 1.2,
                baseline: h * 0.8,
            })
        }
    }
}

/// Extract `(cell_height, baseline)` from the resolved font face's design
/// metrics, scaled to the requested point size.
///
/// The brief sketches `GetFontFace(0)` on the font family, but that method does
/// not exist in windows-rs 0.62; the resolved face is reached through
/// `IDWriteTextFormat::GetFontCollection` → `FindFamilyName` →
/// `GetFontFamily` → `GetFirstMatchingFont` → `CreateFontFace` →
/// `IDWriteFontFace::GetMetrics`. Returns `None` (logging why) when the face
/// cannot be resolved so the caller falls back to the layout heuristic instead
/// of failing the whole measurement.
fn font_face_metrics(font: &Font, format: &IDWriteTextFormat) -> Option<(f32, f32)> {
    let collection: IDWriteFontCollection =
        unsafe { format.GetFontCollection() }.map_err(log_debug_io).ok()?;

    let family_name = HSTRING::from(&font.family);
    let mut index: u32 = 0;
    let mut exists = BOOL(0);
    if unsafe { collection.FindFamilyName(&family_name, &mut index, &mut exists) }.is_err() {
        return None;
    }
    if !exists.as_bool() {
        log::debug!("font family {:?} not in system collection; using heuristic metrics", font.family);
        return None;
    }

    let family: IDWriteFontFamily =
        unsafe { collection.GetFontFamily(index) }.map_err(log_debug_io).ok()?;
    let dw_font: IDWriteFont = unsafe {
        family.GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT(font.weight as i32),
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        )
    }
    .map_err(log_debug_io)
    .ok()?;
    let font_face: IDWriteFontFace =
        unsafe { dw_font.CreateFontFace() }.map_err(log_debug_io).ok()?;

    let mut fm = DWRITE_FONT_METRICS::default();
    unsafe { font_face.GetMetrics(&mut fm) };
    let design_units_per_em = fm.designUnitsPerEm as f32;
    if design_units_per_em <= 0.0 {
        return None;
    }
    let scale = font.size / design_units_per_em;
    let ascent = fm.ascent as f32 * scale;
    let descent = fm.descent as f32 * scale;
    Some((ascent + descent, ascent))
}

/// Map a windows-rs error to `io::Error`, keeping the full HRESULT as the
/// error's inner value.
fn to_io(e: windows::core::Error) -> io::Error {
    io::Error::other(e)
}

/// Map a windows-rs error to `io::Error` while logging it at debug level.
///
/// Used only by the best-effort font-face metrics path, where a failure falls
/// back to the layout heuristic rather than failing the measurement.
fn log_debug_io(e: windows::core::Error) -> io::Error {
    log::debug!("font-face metrics unavailable ({}); using heuristic metrics", e);
    io::Error::other(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consolas_metrics_are_sane() {
        let font = Font { family: "Consolas".into(), size: 12.0, weight: 400 };
        let engine = FontEngine::new(&font).expect("create engine");
        assert!(engine.metrics.cell_width > 5.0 && engine.metrics.cell_width < 30.0);
        assert!(engine.metrics.cell_height > 8.0 && engine.metrics.cell_height < 40.0);
        assert!(engine.metrics.baseline > 0.0);
    }

    #[test]
    fn cjk_glyph_layout_width_vs_cell() {
        // Diagnose #52: does a CJK glyph actually occupy exactly 2 cells when
        // drawn? cell_width is measured from "M" (~0.56 em in Consolas); a
        // fallback CJK glyph advances 1.0 em. If the layout width is not ~2x
        // cell_width, each wide char shifts subsequent drawing (and the gap
        // between text and the grid-positioned cursor) by the difference.
        let font = Font { family: "Consolas".into(), size: 12.0, weight: 400 };
        let engine = FontEngine::new(&font).expect("create engine");
        let cw = engine.metrics.cell_width;
        let text: Vec<u16> = "你".encode_utf16().collect();
        let layout: IDWriteTextLayout = unsafe {
            engine.factory.CreateTextLayout(&text, &engine.text_format, f32::MAX, f32::MAX)
        }
        .expect("layout");
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut m) }.expect("metrics");
        eprintln!("cell_width={cw} CJK_layout_width={} ratio={}", m.width, m.width / cw);
        // Not asserted tightly — only that a CJK glyph is wider than one cell,
        // which the emulation already guarantees (it advances the cursor by 2).
        assert!(m.width > cw, "CJK glyph must be wider than one cell");
    }

    #[test]
    fn cell_for_counts_wide_glyphs() {
        let font = Font { family: "Consolas".into(), size: 12.0, weight: 400 };
        let engine = FontEngine::new(&font).expect("create engine");
        // A glyph twice as wide as one cell occupies two cells; a narrow glyph
        // never reports fewer than one.
        assert!(engine.cell_for(engine.metrics.cell_width * 2.0) >= 2.0);
        assert_eq!(engine.cell_for(engine.metrics.cell_width / 2.0), 1.0);
    }

}
