//! Direct3D 11 / DirectComposition / Direct2D renderer core.
//!
//! Owns the full presentation pipeline that draws the terminal grid and
//! cursor:
//!
//! * a D3D11 hardware device with BGRA support,
//! * a DXGI composition swap chain (`FLIP_SEQUENTIAL`, premultiplied alpha),
//! * a DirectComposition device/target/visual wired to the window,
//! * a Direct2D device context that renders text runs and the cursor.
//!
//! The pipeline is built in [`Renderer::new`] (Step 1 of the task), the grid is
//! drawn in [`Renderer::render`] (Step 2), and the window drives both from
//! `WM_PAINT` / `WM_SIZE` (Step 3). All coordinates are DIPs at the D2D
//! device-context DPI (96 by default), which keeps the layout arithmetic equal
//! to physical pixels for the 1:1 composition swap chain.

use std::io;

use alacritty_terminal::grid::GridIterator;
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{RenderableContent, RenderableCursor};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateDevice, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE, ID2D1Bitmap1, ID2D1Device,
    ID2D1DeviceContext, ID2D1Image, ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain,
    IDXGISwapChain1,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::config::model::{Background, Font, Rgb, Theme};
use crate::tabs::bar::TabBarCell;
use crate::terminal::background::BackgroundLayer;
use crate::terminal::font::{tab_font_engine, FontEngine, TextMetrics};

/// Number of buffers in the flip-model composition swap chain.
const BUFFER_COUNT: u32 = 2;

/// The Direct2D/DirectComposition renderer.
pub struct Renderer {
    /// Direct2D device context: creates the swap-chain bitmaps and the target.
    d2d_ctx: ID2D1DeviceContext,
    /// `ID2D1RenderTarget` view of `d2d_ctx` (same COM object) — exposes the
    /// drawing calls (`BeginDraw`, `Clear`, `FillRectangle`, `DrawTextLayout`).
    render_target: ID2D1RenderTarget,
    /// Composition swap chain that owns the presentable buffers.
    swap_chain: IDXGISwapChain1,
    /// DirectComposition device; must stay alive for the visual to composite.
    dcomp_device: IDCompositionDevice,
    /// Window target the visual is rooted into.
    dcomp_target: IDCompositionTarget,
    /// Root visual whose content is the swap chain.
    dcomp_visual: IDCompositionVisual,
    /// Font engine (factories + text format + cell metrics) for the terminal.
    font: FontEngine,
    /// The tab bar's own text format, independent of `font` (its own family /
    /// size from `Config::tab_font`). Zoom and terminal-font changes never
    /// touch it.
    tab_format: IDWriteTextFormat,
    /// Measured line height of the tab font; drives the tab-bar thickness so a
    /// larger tab font grows the bar instead of clipping the titles.
    tab_metrics: TextMetrics,
    /// Current theme; the fallback for any color the live palette does not carry.
    theme: Theme,
    /// Synthesized background (solid color + optional image under one opacity).
    background: BackgroundLayer,
    /// Swap-chain buffer size in pixels.
    size: (f32, f32),
    /// Whether a frame is currently open (between [`Self::begin_frame`] and
    /// [`Self::end_frame`]). Guards the draw/present calls: if `begin_frame`
    /// fails (e.g. `GetBuffer` or `CreateBitmapFromDxgiSurface`), the D2D
    /// target is not bound, so `render_terminal` / `draw_tab_bar` become no-ops
    /// and `end_frame` skips `EndDraw`/`Present` instead of drawing on or
    /// presenting a stale/null target.
    frame_begun: bool,
}

/// A horizontal span of cells sharing one foreground, background and underline
/// state — the smallest unit the renderer draws.
struct Run {
    /// Grid row (0 = top visible line).
    line: usize,
    /// First grid column of the run.
    start_col: usize,
    /// Number of grid columns the run spans.
    cols: usize,
    /// Concatenated glyphs (one per spanned cell, minus wide-char spacers).
    text: String,
    /// True for a standalone wide-glyph run: exactly one CJK glyph spanning
    /// 2 cells (its own cell + the trailing `WIDE_CHAR_SPACER`). Drawn centered
    /// in its 2-cell box so the glyph never drifts from its grid column.
    wide: bool,
    /// The color / underline key the run was aggregated under.
    key: RunKey,
}

/// Equality key used to aggregate adjacent cells into a [`Run`].
#[derive(Clone, Copy, PartialEq, Eq)]
struct RunKey {
    fg: Color,
    bg: Color,
    underline: bool,
    /// SGR 2 (dim/faint): draw the run's ink at half intensity toward black.
    /// elvish emits this for its ghost text; without the flag the renderer
    /// dropped it and drew the hint at full brightness.
    dim: bool,
}

/// A live selection's highlight, applied to every cell it covers.
///
/// The renderer draws selected cells in the theme's selection foreground /
/// background instead of their own colors; overriding the [`RunKey`] during
/// aggregation naturally splits runs at selection boundaries, which is the
/// correct behavior (the selected span gets its own background fill).
struct SelectionOverride {
    /// The selection's grid-space range (from `RenderableContent::selection`).
    range: SelectionRange,
    /// Override foreground (`theme.selection_fg`) as a `Color::Spec`.
    fg: Color,
    /// Override background (`theme.selection_bg`) as a `Color::Spec`.
    bg: Color,
}

/// Wrap a theme color as an alacritty `Color::Spec` (the `RunKey` color type).
fn selection_color(c: crate::config::model::Rgb) -> Color {
    Color::Spec(alacritty_terminal::vte::ansi::Rgb { r: c.r, g: c.g, b: c.b })
}

impl Renderer {
    /// Build the entire Direct3D 11 + DXGI + DirectComposition + Direct2D
    /// pipeline for `hwnd`, sized to the window's current client area.
    ///
    /// `background` carries the background config (opacity + optional image);
    /// the [`BackgroundLayer`] is built here because decoding the image needs
    /// the live Direct2D device context.
    pub fn new(
        hwnd: HWND,
        font: &FontEngine,
        tab_font: &Font,
        theme: &Theme,
        background: &Background,
    ) -> io::Result<Renderer> {
        // (px_w, px_h): physical client size the swap chain is created at.
        let (px_w, px_h) = client_size(hwnd)?;

        // 1. D3D11 device with BGRA support (required by Direct2D).
        let mut device: Option<ID3D11Device> = None;
        let mut feature_level = D3D_FEATURE_LEVEL(0);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                None,
            )
            .map_err(to_io)?;
        }
        let device = device.ok_or_else(|| io::Error::other("D3D11CreateDevice returned no device"))?;
        log::debug!("renderer: D3D11 device at feature level {}", feature_level.0);
        let dxgi_device: IDXGIDevice = device.cast().map_err(to_io)?;

        // 2. DXGI factory + composition swap chain.
        let factory: IDXGIFactory2 =
            unsafe { CreateDXGIFactory2::<IDXGIFactory2>(DXGI_CREATE_FACTORY_FLAGS(0)) }
                .map_err(to_io)?;
        let swap_chain_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: px_w,
            Height: px_h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFER_COUNT,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain: IDXGISwapChain1 = unsafe {
            factory.CreateSwapChainForComposition(&dxgi_device, &swap_chain_desc, None)
        }
        .map_err(to_io)?;

        // 3. DirectComposition: device -> target -> visual -> swap chain.
        let dcomp_device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice::<_, IDCompositionDevice>(&dxgi_device) }
                .map_err(to_io)?;
        let dcomp_target: IDCompositionTarget =
            unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true) }.map_err(to_io)?;
        let dcomp_visual: IDCompositionVisual =
            unsafe { dcomp_device.CreateVisual() }.map_err(to_io)?;
        unsafe { dcomp_visual.SetContent(&swap_chain) }.map_err(to_io)?;
        unsafe { dcomp_target.SetRoot(&dcomp_visual) }.map_err(to_io)?;
        unsafe { dcomp_device.Commit() }.map_err(to_io)?;

        // 4. Direct2D device + device context.
        let d2d_device: ID2D1Device =
            unsafe { D2D1CreateDevice(&dxgi_device, None) }.map_err(to_io)?;
        let d2d_ctx: ID2D1DeviceContext = unsafe {
            d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
        }
        .map_err(to_io)?;
        let render_target: ID2D1RenderTarget = d2d_ctx.cast().map_err(to_io)?;

        // Background synthesis: build now while the D2D context is at hand, so
        // a configured image is decoded to a bitmap once (not per frame).
        let background_layer = BackgroundLayer::load(background, theme.background, &d2d_ctx);

        // The tab bar text format + line height: built from the tab bar's OWN
        // font on the shared factory (no second DirectWrite factory needed).
        let (tab_format, tab_metrics) = tab_font_engine(tab_font, &font.factory)?;

        Ok(Renderer {
            d2d_ctx,
            render_target,
            swap_chain,
            dcomp_device,
            dcomp_target,
            dcomp_visual,
            font: FontEngine {
                factory: font.factory.clone(),
                d2d_factory: font.d2d_factory.clone(),
                text_format: font.text_format.clone(),
                metrics: font.metrics,
            },
            tab_format,
            tab_metrics,
            theme: theme.clone(),
            background: background_layer,
            size: (px_w as f32, px_h as f32),
            frame_begun: false,
        })
    }

    /// Begin a frame: acquire the swap-chain back buffer, bind it as the D2D
    /// target, clear it, and paint the background layer. The caller then draws
    /// the terminal text ([`Self::render_terminal`]) and the tab bar
    /// ([`Self::draw_tab_bar`]), then calls [`Self::end_frame`].
    ///
    /// ONE frame carries BOTH the terminal and the tab bar. The previous
    /// implementation presented after `render()` and again after
    /// `draw_tab_bar()` — two `GetBuffer(0)`/`BeginDraw`/`EndDraw`/`Present`
    /// cycles per `WM_PAINT` — which with a 2-buffer flip chain left the bar's
    /// buffer (whose terminal area was never freshly painted) on screen.
    pub fn begin_frame(&mut self) -> io::Result<()> {
        // A frame is not open until the target is successfully bound; clear the
        // flag first so any `?` below leaves the guard set (the draw/present
        // calls then become no-ops instead of touching a stale/null target).
        self.frame_begun = false;
        // Swap-chain back buffer -> D2D bitmap target.
        let swap_chain: &IDXGISwapChain = (&self.swap_chain).into();
        let surface: IDXGISurface =
            unsafe { swap_chain.GetBuffer::<IDXGISurface>(0) }.map_err(to_io)?;
        let bitmap: ID2D1Bitmap1 =
            unsafe { self.d2d_ctx.CreateBitmapFromDxgiSurface(&surface, None) }.map_err(to_io)?;
        unsafe { self.d2d_ctx.SetTarget(&bitmap) };

        // The surface is cleared to TRANSPARENT so the desktop shows through
        // the window; the background layer then paints the solid fill + image
        // at the unified opacity. Text / cursor drawn after are fully opaque.
        let transparent = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        unsafe { self.render_target.BeginDraw() };
        unsafe { self.render_target.Clear(Some(&transparent)) };
        self.background.draw(&self.d2d_ctx, self.size);
        // The target is bound and the draw batch is open; only now is the frame
        // considered begun, so a failure above keeps the guard set.
        self.frame_begun = true;
        Ok(())
    }

    /// Draw the terminal text of `content` into the current frame, clipped and
    /// translated to `terminal_rect`.
    ///
    /// Call between [`Self::begin_frame`] and [`Self::end_frame`]. `cells` is
    /// the grid size `(columns, screen_lines)`; it bounds how many rows are
    /// drawn (rows past the pane's own screen lines simply have no runs,
    /// leaving the cleared background).
    ///
    /// The content is taken **by value**: `RenderableContent::display_iter` is
    /// a `GridIterator` that is neither `Clone` nor `Copy`, so it can only be
    /// consumed by moving it out of the struct. This is a necessary deviation
    /// from the brief's `&RenderableContent` sketch — the field is destructured
    /// up front and only the iterator is consumed; `colors`/`cursor` are read
    /// afterward.
    pub fn render_terminal(
        &mut self,
        content: RenderableContent<'_>,
        cells: (usize, usize),
        terminal_rect: (f32, f32, f32, f32),
    ) -> io::Result<()> {
        // No-op unless a frame is actually open (a failed `begin_frame` left the
        // D2D target unbound; drawing on it would clip/transform a stale image).
        if !self.frame_begun {
            return Ok(());
        }
        let (_, rows) = cells;

        // Clip the terminal text to the terminal rect and translate the render
        // target by its origin, so `draw_run`/`draw_cursor`'s absolute
        // `(col * cell_width, line * cell_height)` math lands inside the
        // terminal area. The background above already painted the full client,
        // so the strip the tab bar occupies keeps its (background) fill; the
        // tab bar itself is drawn by `draw_tab_bar` after this method.
        let (rx, ry, rw, rh) = terminal_rect;
        let clip = D2D_RECT_F { left: rx, top: ry, right: rx + rw, bottom: ry + rh };
        unsafe {
            self.render_target
                .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        unsafe {
            self.render_target
                .SetTransform(&windows_numerics::Matrix3x2::translation(rx, ry));
        }

        // Split the content: the grid iterator is consumed by run collection,
        // while colors, the cursor, the selection and the display offset are
        // read after it. `display_offset` is required to map the grid-absolute
        // lines the iterator yields (and the cursor's line) onto visible screen
        // rows; `selection` (if any) highlights the covered cells.
        let RenderableContent { display_iter, cursor, colors, display_offset, selection, .. } =
            content;

        // Selected cells draw in the theme's selection colors instead of their
        // own. `RenderableContent::selection` is `None` when there is no (or an
        // empty) selection, so the override is only present when something is
        // actually selected.
        let selection_override = selection.map(|range| SelectionOverride {
            range,
            fg: selection_color(self.theme.selection_fg),
            bg: selection_color(self.theme.selection_bg),
        });

        let lines = collect_all_runs(display_iter, rows, display_offset, selection_override.as_ref());
        for line in &lines {
            for run in line {
                draw_run(&self.render_target, &self.font, &self.theme, colors, run)?;
            }
        }
        draw_cursor(
            &self.render_target,
            &cursor,
            &self.font.metrics,
            &self.theme,
            display_offset,
            rows,
        )?;

        // Restore the identity transform and pop the clip so the next draw
        // call starts clean (EndDraw happens in end_frame, after the tab bar).
        unsafe {
            self.render_target.SetTransform(&windows_numerics::Matrix3x2::identity());
        }
        unsafe {
            self.render_target.PopAxisAlignedClip();
        }

        Ok(())
    }

    /// Draw the tab bar into the current frame (absolute client coordinates).
    ///
    /// Called AFTER [`Self::render_terminal`] in the frame sequence (between
    /// [`Self::begin_frame`] and [`Self::end_frame`]): the terminal text was
    /// clipped to the terminal rect, and this fills the dock-edge strip with
    /// the tab-bar background and paints each tab's cell (active/inactive fill,
    /// title, close "×"). The swap-chain buffer remains full-client.
    pub fn draw_tab_bar(
        &mut self,
        rect: (f32, f32, f32, f32),
        theme: &Theme,
        cells: &[TabBarCell],
    ) -> io::Result<()> {
        // No-op unless a frame is actually open (see `render_terminal`).
        if !self.frame_begun {
            return Ok(());
        }
        // The whole bar strip: the inactive background tiles empty cells too.
        let (bx, by, bw, bh) = rect;
        let bar_brush: ID2D1SolidColorBrush = unsafe {
            self.render_target
                .CreateSolidColorBrush(&color_f(theme.tab_bar.inactive_bg, 1.0), None)
        }
        .map_err(to_io)?;
        let bar_rect = D2D_RECT_F { left: bx, top: by, right: bx + bw, bottom: by + bh };
        unsafe { self.render_target.FillRectangle(&bar_rect, &bar_brush) };

        for cell in cells {
            let (cx, cy, cw, ch) = cell.rect;
            let bg = if cell.active { theme.tab_bar.active_bg } else { theme.tab_bar.inactive_bg };
            let fg = if cell.active { theme.tab_bar.active_fg } else { theme.tab_bar.inactive_fg };

            // Cell fill.
            let fill_brush: ID2D1SolidColorBrush = unsafe {
                self.render_target.CreateSolidColorBrush(&color_f(bg, 1.0), None)
            }
            .map_err(to_io)?;
            let cell_rect = D2D_RECT_F { left: cx, top: cy, right: cx + cw, bottom: cy + ch };
            unsafe { self.render_target.FillRectangle(&cell_rect, &fill_brush) };

            let fg_brush: ID2D1SolidColorBrush = unsafe {
                self.render_target.CreateSolidColorBrush(&color_f(fg, 1.0), None)
            }
            .map_err(to_io)?;

            // Title text, left-aligned with a small pad. The layout is sized
            // to the space between the pad and the close button, forced onto a
            // single line (NO_WRAP) and drawn clipped (CLIP) so a long title
            // truncates at the cell edge instead of bleeding into the
            // neighboring cells or past the bar. The tab font (`self.tab_format`)
            // is INDEPENDENT of the terminal font: zoom and font.size edits
            // never reshape the tab bar text.
            if !cell.title.is_empty() {
                // At least 1.0: DWrite's CreateTextLayout needs a valid (>=0)
                // box, and a sub-pixel cell should just render no title.
                let title_w = (cw - 4.0 - 14.0).max(1.0);
                let text: Vec<u16> = cell.title.encode_utf16().collect();
                let layout: IDWriteTextLayout = unsafe {
                    self.font.factory.CreateTextLayout(&text, &self.tab_format, title_w, ch)
                }
                .map_err(to_io)?;
                unsafe { let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP); }
                unsafe {
                    self.render_target.DrawTextLayout(
                        windows_numerics::Vector2 { X: cx + 4.0, Y: cy },
                        &layout,
                        &fg_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            }

            // Close "×" at the cell's top-right corner, clipped to the cell.
            let close_text: Vec<u16> = "×".encode_utf16().collect();
            let close_layout: IDWriteTextLayout = unsafe {
                self.font
                    .factory
                    .CreateTextLayout(&close_text, &self.tab_format, 14.0, ch)
            }
            .map_err(to_io)?;
            unsafe {
                self.render_target.DrawTextLayout(
                    windows_numerics::Vector2 { X: cx + cw - 14.0, Y: cy },
                    &close_layout,
                    &fg_brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }

        Ok(())
    }

    /// Draw the settings panel over the full client area. Called between
    /// [`Self::begin_frame`] and [`Self::end_frame`] INSTEAD of the terminal +
    /// tab bar while the panel is open.
    pub fn draw_settings(
        &mut self,
        panel: &crate::settings::SettingsPanel,
        client_w: f32,
        client_h: f32,
    ) -> io::Result<()> {
        if !self.frame_begun {
            return Ok(());
        }
        use crate::settings::{header_tab_rects, row_rect, value_display, SettingsUi, CATEGORIES};
        let theme = &self.theme;
        let ft = &self.font;
        let rt = &self.render_target;
        // Panel geometry scales with the terminal font so the text always fits
        // its rows (#59). This is the SAME ui the wndproc uses for hit-testing
        // and viewport sizing, so paint and clicks stay consistent.
        let ui = SettingsUi::from_line_h(ft.metrics.cell_height);

        // Panel body: a darker shade of the theme background.
        let body_brush: ID2D1SolidColorBrush =
            unsafe { rt.CreateSolidColorBrush(&color_f(darken(theme.background), 1.0), None) }
                .map_err(to_io)?;
        let body = D2D_RECT_F { left: 0.0, top: 0.0, right: client_w, bottom: client_h };
        unsafe { rt.FillRectangle(&body, &body_brush) };

        // Header strip.
        let head_brush: ID2D1SolidColorBrush =
            unsafe { rt.CreateSolidColorBrush(&color_f(theme.tab_bar.inactive_bg, 1.0), None) }
                .map_err(to_io)?;
        let head = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: client_w,
            bottom: ui.header_h,
        };
        unsafe { rt.FillRectangle(&head, &head_brush) };

        // Title.
        draw_text(rt, ft, "设置", ui.pad, ui.text_y(0.0, ui.header_h), 64.0, ui.line_h, theme.tab_bar.active_fg)?;

        // Category tabs.
        let tabs = header_tab_rects(client_w, &ui);
        for (i, (label, cat)) in CATEGORIES.iter().enumerate() {
            let (tx, ty, tw, th) = tabs[i];
            let active = *cat == panel.category();
            let fill = if active { theme.tab_bar.active_bg } else { theme.tab_bar.inactive_bg };
            let text = if active { theme.tab_bar.active_fg } else { theme.tab_bar.inactive_fg };
            let tab_brush: ID2D1SolidColorBrush =
                unsafe { rt.CreateSolidColorBrush(&color_f(fill, 1.0), None) }.map_err(to_io)?;
            let r = D2D_RECT_F { left: tx, top: ty, right: tx + tw, bottom: ty + th };
            unsafe { rt.FillRectangle(&r, &tab_brush) };
            draw_text(rt, ft, label, tx + ui.pad, ui.text_y(ty, th), tw - 2.0 * ui.pad, ui.line_h, text)?;
        }

        // Rows.
        let fields = panel.fields();
        let scroll = panel.scroll();
        let editing = panel.editing();
        let capture = panel.capture();
        let visible = ((client_h - ui.header_h - ui.footer_h) / ui.row_h) as usize;
        for (i, field) in fields.iter().enumerate().skip(scroll).take(visible.max(1)) {
            let (rx, ry, rw, rh) = row_rect(i, scroll, client_w, &ui);
            let focused = i == panel.focus();
            if focused {
                let sel_brush: ID2D1SolidColorBrush =
                    unsafe { rt.CreateSolidColorBrush(&color_f(theme.selection_bg, 1.0), None) }
                        .map_err(to_io)?;
                let r = D2D_RECT_F { left: rx, top: ry, right: rx + rw, bottom: ry + rh };
                unsafe { rt.FillRectangle(&r, &sel_brush) };
            }
            let label_color = if focused { theme.selection_fg } else { theme.foreground };
            let text_y = ui.text_y(ry, rh);
            draw_text(rt, ft, &field.label, rx + ui.pad, text_y, rw * 0.5, ui.line_h, label_color)?;

            // Right side: the current value, the edit buffer, or the capture prompt.
            let value_x = rx + rw * 0.5;
            let value_w = rw * 0.5 - ui.pad;
            if capture == Some(i) {
                draw_text(rt, ft, "按下组合键…", value_x, text_y, value_w, ui.line_h, theme.tab_bar.active_fg)?;
            } else if let Some((er, buf)) = editing {
                if er == i {
                    draw_text(rt, ft, &format!("{buf}▏"), value_x, text_y, value_w, ui.line_h, theme.selection_fg)?;
                    continue;
                }
            }
            let mut text = value_display(&field.value, &field.kind);
            if field.restart {
                text.push_str(" (重启后生效)");
            }
            draw_text(rt, ft, &text, value_x, text_y, value_w, ui.line_h, label_color)?;
        }

        // Footer: error line + Save / Cancel buttons. A focused File row shows a
        // one-line hint so the Delete-to-clear gesture is discoverable (#70).
        if let Some(err) = panel.error() {
            draw_text(rt, ft, err, ui.pad, ui.text_y(client_h - ui.footer_h, ui.footer_h), client_w * 0.6, ui.line_h, Rgb::new(0xff, 0x55, 0x55))?;
        } else if panel.focused_is_file() {
            draw_text(rt, ft, "Delete 清除当前项", ui.pad, ui.text_y(client_h - ui.footer_h, ui.footer_h), client_w * 0.5, ui.line_h, theme.tab_bar.inactive_fg)?;
        }
        let (cancel_rect, save_rect) = crate::settings::footer_rects(client_w, client_h, &ui);
        for (label, rect) in [("取消", cancel_rect), ("保存", save_rect)] {
            let fill = if label == "保存" { theme.tab_bar.active_bg } else { theme.tab_bar.inactive_fg };
            let (bx, by, bw, bh) = rect;
            let btn_brush: ID2D1SolidColorBrush =
                unsafe { rt.CreateSolidColorBrush(&color_f(fill, 1.0), None) }.map_err(to_io)?;
            let r = D2D_RECT_F { left: bx, top: by, right: bx + bw, bottom: by + bh };
            unsafe { rt.FillRectangle(&r, &btn_brush) };
            draw_text(rt, ft, label, bx + ui.pad, ui.text_y(by, bh), bw - 2.0 * ui.pad, ui.line_h, theme.foreground)?;
        }

        Ok(())
    }

    /// End a frame begun with [`Self::begin_frame`]: end the D2D drawing
    /// batch, release the swap-chain buffer reference, and present. The target
    /// is released BEFORE the present so the back buffer can flip.
    ///
    /// If no frame is open (a failed [`Self::begin_frame`]) this is a no-op:
    /// `EndDraw`/`Present` would operate on an indeterminate target. Both calls
    /// also log their HRESULT on failure — `EndDraw` errors indicate a
    /// corrupted D2D device, and `Present` errors surface a lost device
    /// (`DXGI_ERROR_DEVICE_REMOVED`/`RESET`). No recovery is attempted here;
    /// the next `begin_frame` resets the guard.
    pub fn end_frame(&mut self) -> io::Result<()> {
        if !self.frame_begun {
            return Ok(());
        }
        if let Err(e) = unsafe { self.render_target.EndDraw(None, None) } {
            log::error!("renderer: EndDraw failed: {e}");
        }
        // Release the D2D reference to the swap-chain buffer before it flips.
        unsafe { self.d2d_ctx.SetTarget(None::<&ID2D1Image>) };
        let swap_chain: &IDXGISwapChain = (&self.swap_chain).into();
        // `Present` returns the HRESULT directly; `is_err()` covers the
        // `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET` lost-device
        // cases. The HRESULT is logged raw (hex) — it identifies the failure.
        let hr = unsafe { swap_chain.Present(1, DXGI_PRESENT(0)) };
        if hr.is_err() {
            log::error!("renderer: Present failed: HRESULT {:#010x}", hr.0);
        } else {
            // The frame was presented; the next `begin_frame` opens a new one.
            self.frame_begun = false;
        }
        Ok(())
    }

    /// Resize the swap-chain buffers to the given pixel size.
    ///
    /// `px_w` / `px_h` are the client size in pixels; `cells` is accepted for
    /// API compatibility with the interface contract (the caller recomputes the
    /// grid on the next render anyway).
    pub fn resize(&mut self, px_w: f32, px_h: f32, _cells: (usize, usize)) -> io::Result<()> {
        let (w, h) = (px_w.max(1.0) as u32, px_h.max(1.0) as u32);
        let swap_chain: &IDXGISwapChain = (&self.swap_chain).into();
        unsafe {
            swap_chain
                .ResizeBuffers(
                    BUFFER_COUNT,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(to_io)?;
        }
        self.size = (w as f32, h as f32);
        log::debug!("renderer: resized swap chain to {w}x{h}");
        Ok(())
    }

    /// Replace the theme used for fallback color resolution and refresh the
    /// background layer's base color (the theme background). The background
    /// image and opacity are config-level and do not change with the theme.
    pub fn update_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
        self.background.color = theme.background;
    }

    /// Rebuild the background layer from a new background config (opacity,
    /// image, image_fit). Called when settings are saved — the base color is
    /// refreshed by [`Self::update_theme`], which the App calls first.
    pub fn update_background(&mut self, bg: &Background) {
        self.background = BackgroundLayer::load(bg, self.theme.background, &self.d2d_ctx);
    }

    /// The cell geometry the grid is laid out with.
    ///
    /// The App uses this to compute `cells` from the client size.
    pub fn metrics(&self) -> crate::terminal::font::TextMetrics {
        self.font.metrics
    }

    /// The tab bar's measured line height — the thickness driver for the bar.
    ///
    /// Independent of [`Self::metrics`]: a bigger terminal font never grows the
    /// tab bar, and a bigger tab font does (so titles don't clip).
    pub fn tab_metrics(&self) -> crate::terminal::font::TextMetrics {
        self.tab_metrics
    }

    /// Replace the font engine (factories + text format + metrics) with `font`.
    ///
    /// Used by zoom to rebuild the engine at a new point size. The DirectWrite /
    /// Direct2D factories are shared COM handles (cloning them keeps both
    /// engines alive), so only the cached text format and cell metrics differ.
    /// The TAB bar format is deliberately left untouched: zoom only affects
    /// terminal text.
    pub fn set_font(&mut self, font: &FontEngine) {
        self.font = FontEngine {
            factory: font.factory.clone(),
            d2d_factory: font.d2d_factory.clone(),
            text_format: font.text_format.clone(),
            metrics: font.metrics,
        };
    }

    /// Rebuild the tab bar's text format + line height from `tab_font`.
    ///
    /// Called when settings are saved (the tab font is configurable). Uses the
    /// current shared DirectWrite factory; a bad family degrades to the
    /// documented heuristic metrics rather than failing.
    pub fn set_tab_font(&mut self, tab_font: &Font) {
        if let Ok((format, metrics)) = tab_font_engine(tab_font, &self.font.factory) {
            self.tab_format = format;
            self.tab_metrics = metrics;
        }
    }
}

/// Current client size of `hwnd` in pixels.
fn client_size(hwnd: HWND) -> io::Result<(u32, u32)> {
    let mut rect = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rect).map_err(to_io)? };
    Ok(((rect.right - rect.left).max(1) as u32, (rect.bottom - rect.top).max(1) as u32))
}

/// Map a grid-absolute line (as yielded by `display_iter`, or as stored in
/// `RenderableCursor::point.line`) to its visible screen row.
///
/// Scrolling the viewport up by `display_offset` shifts the content up by that
/// many rows, so an absolute line `L` is displayed at screen row
/// `L + display_offset`. This follows `Grid::display_iter`, which starts at
/// `Line(-display_offset - 1)` and advances before yielding — i.e. the first
/// yielded line is `-display_offset`, and adding `display_offset` maps every
/// yielded line into `0..screen_lines`. The same space is used by
/// `RenderableCursor::point.line` (`Storage::compute_index` constrains it to
/// `0..screen_lines` for the live screen), so the cursor maps identically and
/// only needs clipping when the scrollback has pushed it off the viewport.
#[inline]
fn visible_row(line: i32, display_offset: usize) -> i32 {
    line + display_offset as i32
}

/// Aggregate every line's cells into runs, one bucket per visible row.
///
/// `iter` is the pane's display iterator; it is consumed once here (the caller
/// cannot re-iterate per line), so runs are bucketed per line in a single pass.
/// `display_offset` maps the grid-absolute lines the iterator yields onto
/// screen rows (see [`visible_row`]); lines outside `0..rows` are skipped.
///
/// `selection` optionally overrides the fg/bg of every cell it covers, so a
/// live selection renders highlighted. Membership uses alacritty's own
/// `SelectionRange::contains` on the cell's grid point, which matches the
/// renderer's coordinate space exactly (including wrapped lines).
fn collect_all_runs(
    iter: GridIterator<'_, Cell>,
    rows: usize,
    display_offset: usize,
    selection: Option<&SelectionOverride>,
) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = (0..rows).map(|_| Vec::new()).collect();
    let mut current: Option<Run> = None;

    for idx in iter {
        let row = visible_row(idx.point.line.0, display_offset);
        if row < 0 || row as usize >= rows {
            continue;
        }
        let row = row as usize;
        let col = idx.point.column.0;
        let cell = &idx.cell;
        // A WIDE_CHAR_SPACER carries no ink and is already accounted for by its
        // wide glyph's run below; it adds no text, so just skip its column.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let mut key = RunKey {
            fg: cell.fg,
            bg: cell.bg,
            underline: cell.flags.contains(Flags::UNDERLINE),
            dim: cell.flags.contains(Flags::DIM),
        };
        // Selected cells draw in the selection palette. Overriding the key here
        // splits the run at selection boundaries (adjacent cells with different
        // keys are never merged), so the highlight's background fill covers
        // exactly the selected span.
        if let Some(sel) = selection {
            if sel.range.contains(idx.point) {
                key.fg = sel.fg;
                key.bg = sel.bg;
            }
        }

        // A WIDE_CHAR glyph is the first cell of a 2-cell span (its own cell
        // plus the trailing WIDE_CHAR_SPACER, skipped above). Emit it as a
        // standalone run anchored to its grid column: `draw_run` lays it out in
        // an exact 2-cell box. Drawn inline in a mixed run, the CJK fallback
        // font's narrower advance (~1.8 cells vs the 2.0 cell grid span) would
        // creep every later glyph left of its grid position — and the
        // grid-positioned cursor right of the text — accumulating with each
        // wide char (#52).
        if cell.flags.contains(Flags::WIDE_CHAR) {
            let finished = current.take();
            if let Some(finished) = finished {
                lines[finished.line].push(finished);
            }
            current = Some(Run {
                line: row,
                start_col: col,
                cols: 2,
                text: String::from(cell.c),
                wide: true,
                key,
            });
            continue;
        }

        if let Some(run) = current.as_mut() {
            // A wide run is exactly one 2-cell glyph; the following narrow cell
            // lands at `start_col + 2` and must NOT be absorbed into it (its
            // extent happens to align, but the ink is centered in the 2-cell
            // box, so merging would widen the box and shift the centering).
            if !run.wide
                && run.line == row
                && run.key == key
                && run.start_col + run.cols == col
            {
                run.text.push(cell.c);
                run.cols += 1;
                continue;
            }
            let finished = current.take().unwrap();
            lines[finished.line].push(finished);
        }
        current = Some(Run {
            line: row,
            start_col: col,
            cols: 1,
            text: String::from(cell.c),
            wide: false,
            key,
        });
    }
    if let Some(run) = current.take() {
        lines[run.line].push(run);
    }
    lines
}

/// Halve each channel toward black, matching the SGR 2 (dim/faint) attribute.
///
/// This is how elvish's ghost text (and dim text in WT/tabby) reads: the
/// foreground is rendered at ~50% intensity as a dark gray instead of the
/// full-brightness ink.
#[inline]
fn dim_rgb(rgb: Rgb) -> Rgb {
    Rgb::new(rgb.r / 2, rgb.g / 2, rgb.b / 2)
}

/// Draw one run: an optional background fill, the glyphs, and an underline.
fn draw_run(
    rt: &ID2D1RenderTarget,
    font: &FontEngine,
    theme: &Theme,
    palette: &Colors,
    run: &Run,
) -> io::Result<()> {
    let x = run.start_col as f32 * font.metrics.cell_width;
    let y = run.line as f32 * font.metrics.cell_height;
    let w = run.cols as f32 * font.metrics.cell_width;
    let h = font.metrics.cell_height;

    // Skip truly empty runs (only spaces on the default background) — there is
    // no ink and no fill to emit, so drawing them wastes a brush + layout.
    let bg_is_default = run.key.bg == Color::Named(NamedColor::Background)
        && palette[NamedColor::Background].is_none();
    let only_spaces = run.text.chars().all(|c| c == ' ');
    if only_spaces && bg_is_default && !run.key.underline {
        return Ok(());
    }

    // Foreground ink: resolved, then halved toward black when the run is dim.
    // The background is never dimmed — dim affects the ink only.
    let fg = resolve_color(run.key.fg, palette, theme);
    let fg = if run.key.dim { dim_rgb(fg) } else { fg };

    // Background fill, unless it is the (already cleared) default background.
    if !bg_is_default {
        let bg = resolve_color(run.key.bg, palette, theme);
        let brush: ID2D1SolidColorBrush = unsafe { rt.CreateSolidColorBrush(&color_f(bg, 1.0), None) }
            .map_err(to_io)?;
        let rect = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
        unsafe { rt.FillRectangle(&rect, &brush) };
    }

    // Glyphs. The layout is sized to the run's cell span; with a monospace
    // face the text never wraps. The layout is drawn at the cell origin, and
    // because the text format uses the same font size the metrics were measured
    // with, the layout's baseline lands exactly on `metrics.baseline`.
    if !run.text.is_empty() {
        let text: Vec<u16> = run.text.encode_utf16().collect();
        let layout: IDWriteTextLayout =
            unsafe { font.factory.CreateTextLayout(&text, &font.text_format, w, h) }
                .map_err(to_io)?;
        // A wide-glyph run spans 2 cells but its CJK glyph advances ~1.8 cells;
        // centering distributes that slack evenly so consecutive wide chars
        // keep even inter-glyph gaps instead of hugging the box's left edge.
        if run.wide {
            unsafe { layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) }.map_err(to_io)?;
        }
        let brush: ID2D1SolidColorBrush = unsafe { rt.CreateSolidColorBrush(&color_f(fg, 1.0), None) }
            .map_err(to_io)?;
        unsafe {
            rt.DrawTextLayout(
                windows_numerics::Vector2 { X: x, Y: y },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }

    // Underline: a 1px bar along the bottom of the run, in the (dimmed) ink color.
    if run.key.underline {
        let brush: ID2D1SolidColorBrush = unsafe { rt.CreateSolidColorBrush(&color_f(fg, 1.0), None) }
            .map_err(to_io)?;
        let rect = D2D_RECT_F { left: x, top: y + h - 1.0, right: x + w, bottom: y + h };
        unsafe { rt.FillRectangle(&rect, &brush) };
    }
    Ok(())
}

/// Draw the terminal cursor at its grid point.
///
/// `display_offset` maps the cursor's grid-absolute line onto its visible
/// screen row (see [`visible_row`]); the cursor is clipped when the scrollback
/// has pushed it off the viewport (`row` outside `0..rows`).
fn draw_cursor(
    rt: &ID2D1RenderTarget,
    cursor: &RenderableCursor,
    metrics: &crate::terminal::font::TextMetrics,
    theme: &Theme,
    display_offset: usize,
    rows: usize,
) -> io::Result<()> {
    if cursor.shape == CursorShape::Hidden {
        return Ok(());
    }
    let row = visible_row(cursor.point.line.0, display_offset);
    if row < 0 || row as usize >= rows {
        return Ok(());
    }
    let line = row as usize;
    let col = cursor.point.column.0;
    let x = col as f32 * metrics.cell_width;
    let y = line as f32 * metrics.cell_height;
    let w = metrics.cell_width;
    let h = metrics.cell_height;

    let brush: ID2D1SolidColorBrush =
        unsafe { rt.CreateSolidColorBrush(&color_f(theme.cursor, 1.0), None) }.map_err(to_io)?;

    match cursor.shape {
        // Solid block: the whole cell.
        CursorShape::Block => {
            let rect = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
            unsafe { rt.FillRectangle(&rect, &brush) };
        }
        // I-beam caret: a thin vertical bar on the left edge.
        CursorShape::Beam => {
            let rect = D2D_RECT_F { left: x, top: y, right: x + 2.0, bottom: y + h };
            unsafe { rt.FillRectangle(&rect, &brush) };
        }
        // Underline caret: a bar along the bottom edge.
        CursorShape::Underline => {
            let rect = D2D_RECT_F { left: x, top: y + h - 2.0, right: x + w, bottom: y + h };
            unsafe { rt.FillRectangle(&rect, &brush) };
        }
        // Hollow block (e.g. when the window is unfocused): a 1px outline.
        CursorShape::HollowBlock => {
            let top = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + 1.0 };
            let bottom = D2D_RECT_F { left: x, top: y + h - 1.0, right: x + w, bottom: y + h };
            let left = D2D_RECT_F { left: x, top: y, right: x + 1.0, bottom: y + h };
            let right = D2D_RECT_F { left: x + w - 1.0, top: y, right: x + w, bottom: y + h };
            unsafe {
                rt.FillRectangle(&top, &brush);
                rt.FillRectangle(&bottom, &brush);
                rt.FillRectangle(&left, &brush);
                rt.FillRectangle(&right, &brush);
            }
        }
        CursorShape::Hidden => return Ok(()),
    }
    Ok(())
}

/// Resolve a cell color against the live palette, falling back to the theme.
///
/// Priority, matching the task contract: an explicit `Spec(Rgb)` wins; an
/// `Indexed(i)` below 16 reads the palette's ANSI slot (theme fallback); an
/// `Indexed(i)` at/above 16 uses the fixed xterm 256-color table; a `Named`
/// color reads the palette's named slot (theme fallback).
fn resolve_color(color: Color, palette: &Colors, theme: &Theme) -> Rgb {
    match color {
        Color::Spec(rgb) => Rgb::new(rgb.r, rgb.g, rgb.b),
        Color::Indexed(i) if i < 16 => {
            let slot = palette[i as usize];
            slot.map(|c| Rgb::new(c.r, c.g, c.b)).unwrap_or_else(|| {
                if i < 8 {
                    theme.normal[i as usize]
                } else {
                    theme.bright[i as usize - 8]
                }
            })
        }
        Color::Indexed(i) => xterm_256(i),
        Color::Named(name) => palette[name]
            .map(|c| Rgb::new(c.r, c.g, c.b))
            .unwrap_or_else(|| named_fallback(name, theme)),
    }
}

/// Theme fallback for a named color not overridden by the live palette.
fn named_fallback(name: NamedColor, theme: &Theme) -> Rgb {
    match name {
        NamedColor::Foreground => theme.foreground,
        NamedColor::Background => theme.background,
        NamedColor::Cursor => theme.cursor,
        NamedColor::Black => theme.normal[0],
        NamedColor::Red => theme.normal[1],
        NamedColor::Green => theme.normal[2],
        NamedColor::Yellow => theme.normal[3],
        NamedColor::Blue => theme.normal[4],
        NamedColor::Magenta => theme.normal[5],
        NamedColor::Cyan => theme.normal[6],
        NamedColor::White => theme.normal[7],
        NamedColor::BrightBlack => theme.bright[0],
        NamedColor::BrightRed => theme.bright[1],
        NamedColor::BrightGreen => theme.bright[2],
        NamedColor::BrightYellow => theme.bright[3],
        NamedColor::BrightBlue => theme.bright[4],
        NamedColor::BrightMagenta => theme.bright[5],
        NamedColor::BrightCyan => theme.bright[6],
        NamedColor::BrightWhite => theme.bright[7],
        // Dim colors / dim foreground are not part of the 16-color theme;
        // approximate with their non-dim counterpart.
        NamedColor::DimBlack => theme.normal[0],
        NamedColor::DimRed => theme.normal[1],
        NamedColor::DimGreen => theme.normal[2],
        NamedColor::DimYellow => theme.normal[3],
        NamedColor::DimBlue => theme.normal[4],
        NamedColor::DimMagenta => theme.normal[5],
        NamedColor::DimCyan => theme.normal[6],
        NamedColor::DimWhite => theme.normal[7],
        NamedColor::DimForeground => theme.foreground,
        NamedColor::BrightForeground => theme.foreground,
    }
}

/// The fixed xterm 256-color table for indices 16..=255.
///
/// 16..232 is a 6x6x6 color cube; 232..256 is a 24-step grayscale ramp.
fn xterm_256(i: u8) -> Rgb {
    let i = i as u16;
    if i < 232 {
        let idx = i - 16;
        let r = idx / 36;
        let g = (idx / 6) % 6;
        let b = idx % 6;
        let channel = |c: u16| if c == 0 { 0 } else { 55 + c as u8 * 40 };
        Rgb::new(channel(r), channel(g), channel(b))
    } else {
        let v = 8 + (i - 232) as u8 * 10;
        Rgb::new(v, v, v)
    }
}

/// Convert a theme color to a Direct2D color with the given alpha.
fn color_f(c: Rgb, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r as f32 / 255.0,
        g: c.g as f32 / 255.0,
        b: c.b as f32 / 255.0,
        a,
    }
}

/// Draw a single-line text at `(x, y)` sized `(w, h)` in `color`.
fn draw_text(
    rt: &ID2D1RenderTarget,
    font: &FontEngine,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Rgb,
) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout: IDWriteTextLayout =
        unsafe { font.factory.CreateTextLayout(&wide, &font.text_format, w.max(1.0), h.max(1.0)) }
            .map_err(to_io)?;
    let brush: ID2D1SolidColorBrush =
        unsafe { rt.CreateSolidColorBrush(&color_f(color, 1.0), None) }.map_err(to_io)?;
    unsafe {
        rt.DrawTextLayout(
            windows_numerics::Vector2 { X: x, Y: y },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
    Ok(())
}

/// A panel background tone: a fixed fraction of the theme background.
fn darken(c: Rgb) -> Rgb {
    Rgb::new((c.r as f32 * 0.4) as u8, (c.g as f32 * 0.4) as u8, (c.b as f32 * 0.4) as u8)
}

/// Map a windows-rs error to `io::Error`, keeping the full HRESULT as the
/// error's inner value.
fn to_io(e: windows::core::Error) -> io::Error {
    io::Error::other(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb as AnsiRgb;
    use crate::terminal::emulation::TerminalPane;

    #[test]
    fn xterm_256_cube_corners() {
        // Cube start (16): black.
        assert_eq!(xterm_256(16), Rgb::new(0, 0, 0));
        // First cube step: 0x00 -> 0x5f (95).
        assert_eq!(xterm_256(17), Rgb::new(0, 0, 95));
        // Cube end (231): 255,255,255.
        assert_eq!(xterm_256(231), Rgb::new(255, 255, 255));
        // Grayscale ramp start (232) / end (255).
        assert_eq!(xterm_256(232), Rgb::new(8, 8, 8));
        assert_eq!(xterm_256(255), Rgb::new(238, 238, 238));
    }

    #[test]
    fn xterm_256_mid_cube_channel() {
        // Index 16 + 1*36 + 2*6 + 3 => r=95, g=135, b=175.
        assert_eq!(xterm_256(16 + 36 + 12 + 3), Rgb::new(95, 135, 175));
    }

    #[test]
    fn resolve_spec_and_named_fallback() {
        let theme = Theme::default_dark();
        let palette = Colors::default();
        assert_eq!(
            resolve_color(Color::Spec(AnsiRgb { r: 1, g: 2, b: 3 }), &palette, &theme),
            Rgb::new(1, 2, 3)
        );
        // Named foreground with empty palette falls back to the theme.
        assert_eq!(
            resolve_color(Color::Named(NamedColor::Foreground), &palette, &theme),
            theme.foreground
        );
        // Indexed < 16 with empty palette falls back to the theme ANSI slot.
        assert_eq!(resolve_color(Color::Indexed(1), &palette, &theme), theme.normal[1]);
        assert_eq!(resolve_color(Color::Indexed(9), &palette, &theme), theme.bright[1]);
        // Indexed >= 16 uses the fixed xterm table.
        assert_eq!(
            resolve_color(Color::Indexed(231), &palette, &theme),
            Rgb::new(255, 255, 255)
        );
    }

    #[test]
    fn visible_row_maps_scrollback_into_viewport() {
        // The display iterator yields grid-absolute lines starting at
        // -display_offset, so screen row = line + display_offset.
        assert_eq!(visible_row(-3, 3), 0);
        assert_eq!(visible_row(-2, 3), 1);
        assert_eq!(visible_row(0, 3), 3);
        assert_eq!(visible_row(1, 3), 4);
        // Without scroll a history line maps off-screen and is clipped.
        assert_eq!(visible_row(-1, 0), -1);
    }

    #[test]
    fn collect_all_runs_honors_display_offset() {
        // 4 visible rows, 100 lines of scrollback.
        let mut pane = TerminalPane::new(20, 4, 100);
        // Feed 8 CRLF-terminated lines; the cursor is left on a fresh empty
        // line, so the buffer holds 9 rows: "row00".."row07" plus one empty
        // bottom row (history_size = 9 - 4 = 5).
        for i in 0..8 {
            pane.feed(format!("row{i:02}\r\n").as_bytes());
        }

        // Scroll all the way to the top of history; the offset clamps to 5.
        pane.scroll_display(1000);
        let content = pane.content();
        assert_eq!(content.display_offset, 5);

        // The top of history shows the oldest four fed lines in order, one per
        // visible row — they must not be dropped or shifted to the top rows.
        let RenderableContent { display_iter, .. } = content;
        let lines = collect_all_runs(display_iter, 4, 5, None);
        assert_eq!(lines.len(), 4);
        let row_text = |row: usize| -> String {
            lines[row].iter().map(|run| run.text.clone()).collect::<String>()
        };
        assert_eq!(row_text(0).trim_end(), "row00");
        assert_eq!(row_text(1).trim_end(), "row01");
        assert_eq!(row_text(2).trim_end(), "row02");
        assert_eq!(row_text(3).trim_end(), "row03");
    }

    #[test]
    fn dim_rgb_halves_channels_toward_black() {
        assert_eq!(dim_rgb(Rgb::new(255, 255, 255)), Rgb::new(127, 127, 127));
        assert_eq!(dim_rgb(Rgb::new(200, 100, 50)), Rgb::new(100, 50, 25));
        assert_eq!(dim_rgb(Rgb::new(0, 0, 0)), Rgb::new(0, 0, 0));
    }

    #[test]
    fn dim_attribute_flows_into_run_key() {
        // SGR 2 (dim) applied to "dim" then reset; the run carrying the dimmed
        // text must be flagged so `draw_run` halves its ink toward black.
        let mut pane = TerminalPane::new(20, 1, 100);
        pane.feed("\x1b[2mdim\x1b[0m".as_bytes());
        let RenderableContent { display_iter, .. } = pane.content();
        let lines = collect_all_runs(display_iter, 1, 0, None);
        let dimmed: Vec<&Run> = lines[0].iter().filter(|r| r.key.dim).collect();
        assert_eq!(
            dimmed.len(),
            1,
            "expected exactly one dim run, got {}",
            lines[0].iter().filter(|r| r.key.dim).count()
        );
        assert!(dimmed[0].text.starts_with("dim"), "text was {:?}", dimmed[0].text);
        // The reset clears dim: the trailing empty cells must NOT be dim.
        assert!(
            lines[0].iter().filter(|r| !r.key.dim).all(|r| r.text.chars().all(|c| c == ' ')),
            "non-dim runs should be the empty trailing cells"
        );
    }

    #[test]
    fn wide_char_gets_own_anchored_run() {
        // "a公b" occupies 4 columns: the CJK glyph spans cols 1-2 (col 2 is the
        // WIDE_CHAR_SPACER). The wide glyph must be split into its OWN 2-cell
        // run anchored at its grid column (start_col 1), so its ~1.8-cell ink
        // advance stays inside its box and cannot push later glyphs left of the
        // grid — which made the grid-positioned cursor drift right of the text,
        // accumulating with each CJK char (#52).
        let mut pane = TerminalPane::new(10, 3, 100);
        pane.feed("a公b".as_bytes());
        let RenderableContent { display_iter, .. } = pane.content();
        let lines = collect_all_runs(display_iter, 3, 0, None);
        let runs = &lines[0];
        // 'a' | '公'(cols 1-2) | 'b' + 6 trailing empty cells (same key, merged).
        assert_eq!(runs.len(), 3, "wide glyph must split into its own run");
        assert_eq!((runs[0].start_col, runs[0].cols, runs[0].text.as_str()), (0, 1, "a"));
        assert_eq!((runs[1].start_col, runs[1].cols, runs[1].text.as_str()), (1, 2, "公"));
        assert!(runs[1].wide, "the 2-cell run must be flagged wide");
        assert_eq!((runs[2].start_col, runs[2].cols, runs[2].text.as_str()), (3, 7, "b      "));
    }

    #[test]
    fn cursor_row_mapping_is_consistent_with_runs() {
        let mut pane = TerminalPane::new(20, 4, 100);
        for i in 0..8 {
            pane.feed(format!("row{i:02}\r\n").as_bytes());
        }

        // At the bottom (offset 0) the cursor sits on the empty bottom row
        // (screen row 3), matching where the grid's bottom visible line lives.
        let content = pane.content();
        assert_eq!(content.display_offset, 0);
        let cursor_row = visible_row(content.cursor.point.line.0, content.display_offset);
        assert_eq!(cursor_row, 3);

        // Once scrolled to the top, the cursor (on the newest row) is pushed
        // off the viewport and must be clipped by `draw_cursor`.
        pane.scroll_display(1000);
        let content = pane.content();
        let cursor_row = visible_row(content.cursor.point.line.0, content.display_offset);
        assert!(
            cursor_row < 0 || cursor_row as usize >= 4,
            "cursor must be clipped off-screen, got row {cursor_row}"
        );
    }

    #[test]
    fn collect_all_runs_highlights_selection() {
        use alacritty_terminal::index::{Column, Line, Point};

        let mut pane = TerminalPane::new(20, 3, 100);
        pane.feed(b"hello world");
        // Select linear indices 0..=4 -> "hello" on row 0.
        pane.set_selection_linear(0, 4, 20);
        let content = pane.content();
        let selection = content.selection.expect("a selection is present");
        assert_eq!(selection.start, Point::new(Line(0), Column(0)));
        assert_eq!(selection.end, Point::new(Line(0), Column(4)));

        let theme = Theme::default_dark();
        let sel = SelectionOverride {
            range: selection,
            fg: selection_color(theme.selection_fg),
            bg: selection_color(theme.selection_bg),
        };
        let RenderableContent { display_iter, .. } = content;
        let lines = collect_all_runs(display_iter, 3, 0, Some(&sel));

        // The selected "hello" must be its own run drawn in the selection
        // colors; the rest of the line must NOT use them.
        let runs = &lines[0];
        let sel_run = runs.iter().find(|r| r.key.bg == sel.bg).expect("a selected run exists");
        assert_eq!(sel_run.text, "hello");
        assert_eq!(sel_run.key.fg, sel.fg);
        let unselected: String =
            runs.iter().filter(|r| r.key.bg != sel.bg).map(|r| r.text.clone()).collect();
        assert!(unselected.starts_with(" world"), "unselected text was {unselected:?}");
        assert_eq!(runs.len(), 2, "selection must split the row into exactly two runs");
    }

    #[test]
    fn no_selection_still_anchors_wide_glyph() {
        // A `None` selection override must not change run aggregation: the
        // "a公b" row still splits the wide glyph into its own anchored run.
        let mut pane = TerminalPane::new(10, 3, 100);
        pane.feed("a公b".as_bytes());
        let RenderableContent { display_iter, .. } = pane.content();
        let lines = collect_all_runs(display_iter, 3, 0, None);
        let runs = &lines[0];
        assert_eq!(runs.len(), 3);
        let wide = runs.iter().find(|r| r.wide).expect("a wide run exists");
        assert_eq!((wide.start_col, wide.cols, wide.text.as_str()), (1, 2, "公"));
    }
}
