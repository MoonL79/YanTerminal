//! Drop-down window geometry and slide animation.
//!
//! Task 12 adds the Yakuake-style drop-down behavior: a pure rectangle /
//! animation calculator (this module) plus the wiring in [`super::App`] and
//! [`super::wndproc`] that slides the window in/out from the configured dock
//! edge on F12. This struct holds no Win32 handles — all Win32 interaction
//! lives in the window module.
//!
//! The animation is a cubic ease-out over [`DropDown::anim_ms`] milliseconds:
//! expanding goes 0→1 along the curve, collapsing runs the same curve
//! reversed, and [`DropDown::current_rect`] interpolates the window rectangle
//! between its hidden and expanded positions along the dock axis.

use std::time::Instant;

use crate::config::model::Dock;

/// Expanded drop-down size as a fraction of the docked work-area dimension
/// (height for Top/Bottom docks, width for Left/Right docks).
const DEFAULT_RATIO: f32 = 0.45;

/// The drop-down window's dock edge, visibility, size ratio, and the timestamp
/// anchoring the current slide animation.
pub struct DropDown {
    /// Screen edge the window expands from / collapses toward.
    pub dock: Dock,
    /// Whether the window is expanding (`true`) or collapsing (`false`).
    pub visible: bool,
    /// Fraction of the docked work-area dimension the expanded window covers.
    pub height_ratio: f32,
    /// Instant the current animation started; `current_rect` measures elapsed
    /// time from this.
    pub anim_start: Instant,
    /// Slide duration in milliseconds (150 ms default).
    pub anim_ms: u64,
}

impl DropDown {
    /// A visible drop-down at the given dock edge, ready to slide in from the
    /// hidden position.
    pub fn new(dock: Dock) -> Self {
        DropDown {
            dock,
            visible: true,
            height_ratio: DEFAULT_RATIO,
            anim_start: Instant::now(),
            anim_ms: 150,
        }
    }

    /// The fully-expanded window rectangle `(x, y, w, h)` for the dock edge:
    /// full width for Top/Bottom (height = `height_ratio` of the work area's
    /// height), full height for Left/Right (width = `height_ratio` of the work
    /// area's width), flushed to the docked edge.
    pub fn target_rect(&self, work_area: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
        let (x, y, w, h) = work_area;
        let ratio = self.height_ratio as f64;
        match self.dock {
            Dock::Top => (x, y, w, (h as f64 * ratio).round() as i32),
            Dock::Bottom => {
                let dh = (h as f64 * ratio).round() as i32;
                (x, y + h - dh, w, dh)
            }
            Dock::Left => (x, y, (w as f64 * ratio).round() as i32, h),
            Dock::Right => {
                let dw = (w as f64 * ratio).round() as i32;
                (x + w - dw, y, dw, h)
            }
        }
    }

    /// The window rectangle `(x, y, w, h)` at `now`, interpolated along the
    /// dock axis by a cubic ease-out curve.
    ///
    /// Expanding (`visible == true`) goes `progress = ease` from the hidden
    /// position (fully tucked past the dock edge, zero thickness) to
    /// [`Self::target_rect`]; collapsing (`visible == false`) runs the same
    /// curve reversed (`progress = 1 - ease`), so the slide is symmetric in
    /// time. Intermediate dimensions truncate (`as i32`); sub-pixel differences
    /// are invisible over a 150 ms sweep.
    pub fn current_rect(
        &self,
        work_area: (i32, i32, i32, i32),
        now: Instant,
    ) -> (i32, i32, i32, i32) {
        let (wa_x, wa_y, wa_w, wa_h) = work_area;
        let (tx, ty, tw, th) = self.target_rect(work_area);
        let elapsed = now.duration_since(self.anim_start).as_millis();
        let t = (elapsed as f64 / self.anim_ms as f64).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let progress = if self.visible { ease } else { 1.0 - ease };
        match self.dock {
            Dock::Top => {
                let h = (th as f64 * progress) as i32;
                (tx, ty + th - h, tw, h)
            }
            Dock::Bottom => {
                let h = (th as f64 * progress) as i32;
                (tx, wa_y + wa_h - h, tw, h)
            }
            Dock::Left => {
                let w = (tw as f64 * progress) as i32;
                (tx + tw - w, ty, w, th)
            }
            Dock::Right => {
                let w = (tw as f64 * progress) as i32;
                (wa_x + wa_w - w, ty, w, th)
            }
        }
    }

    /// Flip the visibility and restart the animation clock.
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        self.anim_start = Instant::now();
    }

    /// True once a collapse has run its full duration — the window is fully
    /// hidden and the caller may hide it (`SWP_HIDEWINDOW` / `ShowWindow(SW_HIDE)`).
    pub fn collapsed(&self, now: Instant) -> bool {
        !self.visible && now.duration_since(self.anim_start).as_millis() >= self.anim_ms as u128
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn bottom_dock_target_is_full_width() {
        let d = DropDown::new(Dock::Bottom);
        let wa = (0, 0, 1920, 1080);
        let (x, _y, w, h) = d.target_rect(wa);
        assert_eq!((x, w), (0, 1920));
        assert!(h <= 500); // 45% of 1080 ≈ 486
    }

    #[test]
    fn animation_interpolates_from_hidden() {
        let mut d = DropDown::new(Dock::Top);
        d.anim_start = Instant::now();
        // t≈0, top dock: ease≈0 → the window is still tucked above the work
        // area (y ≈ 90 = wa.y + target height), with near-zero height.
        let (_, y0, _, h0) = d.current_rect((0, 0, 100, 200), Instant::now());
        assert!((y0 as f64) >= 90.0 - 1.0 && (y0 as f64) <= 100.0 + 1.0, "y0={y0}");
        assert!((h0 as f64) < 45.0, "h0={h0}");
    }

    #[test]
    fn collapse_reverses_animation() {
        let mut d = DropDown::new(Dock::Top);
        d.toggle(); // visible → false: collapse, anchored at now
        let start = Instant::now();
        d.anim_start = start;

        // t≈0: collapse just started → still fully shown (y = wa.y, h = target).
        let (_, y0, _, h0) = d.current_rect((0, 0, 100, 200), start);
        assert_eq!(y0, 0, "y0={y0}");
        assert_eq!(h0, 90, "h0={h0}");

        // t ≥ anim_ms: collapse finished → fully hidden (y = wa.y + h, h = 0).
        let end = start + Duration::from_millis(d.anim_ms);
        let (_, y1, _, h1) = d.current_rect((0, 0, 100, 200), end);
        assert_eq!(y1, 90, "y1={y1}");
        assert_eq!(h1, 0, "h1={h1}");
    }

    #[test]
    fn target_rects_for_all_docks() {
        let wa = (0, 0, 1920, 1080);
        let dh = (1080.0_f64 * 0.45).round() as i32; // 486
        let dw = (1920.0_f64 * 0.45).round() as i32; // 864
        assert_eq!(DropDown::new(Dock::Top).target_rect(wa), (0, 0, 1920, dh));
        assert_eq!(DropDown::new(Dock::Bottom).target_rect(wa), (0, 1080 - dh, 1920, dh));
        assert_eq!(DropDown::new(Dock::Left).target_rect(wa), (0, 0, dw, 1080));
        assert_eq!(DropDown::new(Dock::Right).target_rect(wa), (1920 - dw, 0, dw, 1080));
    }

    #[test]
    fn collapsed_flags_only_after_animation() {
        let mut d = DropDown::new(Dock::Bottom);
        let start = Instant::now();
        d.visible = false;
        d.anim_start = start;
        assert!(!d.collapsed(start));
        assert!(d.collapsed(start + Duration::from_millis(d.anim_ms)));
        // A visible drop-down is never "collapsed".
        d.visible = true;
        d.anim_start = start;
        assert!(!d.collapsed(start + Duration::from_millis(d.anim_ms)));
    }
}
