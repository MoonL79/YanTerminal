//! Pure focus-lost retraction decisions.
//!
//! Task 13: decides whether the drop-down should auto-retract when the
//! foreground window changes. The decision is a pure function of the focus
//! scope, whether the terminal itself now owns the foreground, and the
//! monitors of the terminal and the new foreground window. All Win32 work
//! (the WinEvent hook, the monitor cache) lives in [`super::hotkey`]; this
//! module has no FFI so it is unit-testable headlessly.
//!
//! Monitor ids are opaque integers assigned by the hotkey module's monitor
//! cache (insertion order, see [`super::hotkey`]). `None` means "unknown" and
//! is handled conservatively (stay expanded).

use crate::config::model::FocusScope;

/// Whether the drop-down should retract (collapse) after a foreground change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retract {
    /// Collapse the drop-down.
    Retract,
    /// Leave the drop-down expanded.
    Stay,
}

/// Decide whether the drop-down should retract given the focus scope, whether
/// the terminal window itself is the new foreground, and the monitors of the
/// terminal and the new foreground window.
///
/// - A foreground change to the terminal itself always stays.
/// - `Global` scope retracts on any foreground change away from the terminal.
/// - `CurrentMonitor` scope retracts only when the new foreground is on the
///   same monitor as the terminal. Unknown monitors (`None`) are conservative
///   (stay), as is a foreground desktop / null window (treated as
///   same-monitor).
pub fn decide_retract(
    scope: FocusScope,
    fg_is_self: bool,
    terminal_monitor: Option<u32>,
    fg_monitor: Option<u32>,
) -> Retract {
    if fg_is_self {
        return Retract::Stay;
    }
    match scope {
        FocusScope::Global => Retract::Retract,
        FocusScope::CurrentMonitor => match (terminal_monitor, fg_monitor) {
            (Some(a), Some(b)) if a == b => Retract::Retract,
            _ => Retract::Stay,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_decisions() {
        // The terminal itself became foreground → stay.
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, true, Some(1), Some(1)),
            Retract::Stay
        );
        // Global scope: any foreground change retracts.
        assert_eq!(
            decide_retract(FocusScope::Global, false, Some(1), Some(2)),
            Retract::Retract
        );
        // Per-screen: different monitor → stay.
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, false, Some(1), Some(2)),
            Retract::Stay
        );
        // Per-screen: same monitor → retract.
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, false, Some(1), Some(1)),
            Retract::Retract
        );
        // Foreground monitor unknown → conservative stay.
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, false, Some(1), None),
            Retract::Stay
        );
    }

    #[test]
    fn current_monitor_scope_decisions() {
        // Same monitor → retract (auto-hide).
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, false, Some(2), Some(2)),
            Retract::Retract
        );
        // Terminal monitor unknown → conservative stay.
        assert_eq!(
            decide_retract(FocusScope::CurrentMonitor, false, None, Some(1)),
            Retract::Stay
        );
        // Global scope still retracts even when monitors are unknown.
        assert_eq!(
            decide_retract(FocusScope::Global, false, None, None),
            Retract::Retract
        );
    }
}
