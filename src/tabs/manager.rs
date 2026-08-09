//! Tab manager: owns every tab's pane + PTY and the routing between them.
//!
//! Task 15 replaces the single-tab `App` with a [`TabManager`]. It owns the
//! tab list, the [`TabMatrix`] layout, the id → [`Tab`] map and the pid → tab
//! map used to route [`PtyEvent`]s (which carry the child pid) to the right
//! pane. It also owns title bookkeeping (OSC > child process name > shell name)
//! and the per-tab lifecycle: spawn, focus, navigate, move, close.
//!
//! Everything that needs a window/PTY lives here; the pure helpers
//! [`pick_title`] and [`next_active_after_removal`] are unit-testable.

use std::collections::HashMap;
use std::io;
use std::sync::mpsc::Sender;
use std::time::Instant;

use windows::Win32::Foundation::HWND;

use crate::config::model::{Config, Dock};
use crate::input::MoveDir;
use crate::tabs::bar::TabBarItem;
use crate::tabs::matrix::TabMatrix;
use crate::tabs::title::foreground_child_name;
use crate::terminal::emulation::TerminalPane;
use crate::terminal::pty::{Pty, PtyEvent};

/// Minimum title-poll interval in milliseconds. `foreground_child_name` takes
/// a toolhelp snapshot; it must be throttled, never called per data chunk.
const TITLE_POLL_MS: u128 = 500;

/// A tab identifier. `u32` so it is cheap to Copy around and to widen to usize
/// at the pure-matrix boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(pub u32);

/// One open tab: an emulation pane plus the ConPTY child driving it.
pub struct Tab {
    /// This tab's id.
    pub id: TabId,
    /// Terminal emulation pane (the renderer reads its content).
    pub pane: TerminalPane,
    /// ConPTY child running the shell.
    pub pty: Pty,
    /// The display title (what the tab bar shows).
    pub title: String,
    /// The most recent OSC 0/2 window title, if the shell set one.
    pub osc_title: Option<String>,
    /// The shell's basename (fallback title level).
    pub shell_name: String,
}

/// Owns every tab and the routing between PTY events and panes.
pub struct TabManager {
    /// Tab ids in creation order (kept in sync with `matrix.order`).
    pub tabs: Vec<TabId>,
    /// The grid layout / navigation matrix (usize ids; converted at the edge).
    pub matrix: TabMatrix,
    /// The focused tab, if any.
    pub active: Option<TabId>,
    /// id → tab storage.
    tab_map: HashMap<TabId, Tab>,
    /// child pid → tab, for routing PTY events.
    pids: HashMap<u32, TabId>,
    /// Current terminal grid size `(cols, rows)`, applied to every new tab.
    cells: (usize, usize),
    /// When titles were last refreshed (throttles [`Self::poll_titles`]).
    last_title_poll: Instant,
    /// Window the ConPTY reader threads post wake-up messages to.
    hwnd: HWND,
    /// Channel sender shared by every tab's reader thread.
    tx: Sender<PtyEvent>,
    /// The shell command / args every new tab spawns.
    shell_command: String,
    shell_args: Vec<String>,
    /// Configured fallback working directory for new tabs.
    starting_dir: Option<String>,
    /// Scrollback capacity for each pane.
    scrollback: usize,
    /// Maximum width of one tab cell (Top/Bottom docks); the grid column count
    /// is `floor(bar width / this)`.
    tab_max_width: f32,
    /// Shell basename (fallback title level).
    shell_name: String,
    /// Monotonic tab-id counter.
    next_id: u32,
}

impl TabManager {
    /// Spawn the first tab and return a manager sized 80x24 (the App calls
    /// [`Self::set_cells`] with the real grid right after).
    pub fn new(config: &Config, hwnd: HWND, tx: Sender<PtyEvent>) -> io::Result<Self> {
        let mut mgr = TabManager {
            tabs: Vec::new(),
            matrix: TabMatrix::new(config.tab_dock, 1),
            active: None,
            tab_map: HashMap::new(),
            pids: HashMap::new(),
            cells: (80, 24),
            last_title_poll: Instant::now(),
            hwnd,
            tx,
            shell_command: config.shell.command.clone(),
            shell_args: config.shell.args.clone(),
            starting_dir: config.shell.starting_directory.clone(),
            scrollback: config.scrollback,
            tab_max_width: config.tab_max_width,
            shell_name: shell_basename(&config.shell.command),
            next_id: 0,
        };
        mgr.new_tab(None)?;
        Ok(mgr)
    }

    /// Apply a new terminal grid size: resize EVERY tab's pane and PTY.
    ///
    /// A background tab switched to after a zoom / window-resize must keep a
    /// correct grid — if only the active tab were resized, the shell in a
    /// background tab would wrap at the old width and its content would render
    /// at the wrong size when focused. Early-returns when the size is
    /// unchanged (the common no-op path on every `WM_SIZE` / zoom tick).
    pub fn set_cells(&mut self, cols: usize, rows: usize) {
        if self.cells == (cols, rows) {
            return;
        }
        self.cells = (cols, rows);
        for tab in self.tab_map.values_mut() {
            tab.pane.resize(cols, rows);
            let _ = tab.pty.resize(cols as u16, rows as u16);
        }
    }

    /// Spawn a new tab and focus it. `inherit_cwd` (the previous tab's working
    /// directory) wins; otherwise the configured `starting_directory` is used.
    pub fn new_tab(&mut self, inherit_cwd: Option<&str>) -> io::Result<TabId> {
        let id = TabId(self.next_id);
        self.next_id += 1;
        let (cols, rows) = self.cells;
        let cwd = inherit_cwd
            .map(|s| s.to_string())
            .or_else(|| self.starting_dir.clone());
        let pty = Pty::spawn(
            &self.shell_command,
            &self.shell_args,
            cwd.as_deref(),
            cols as u16,
            rows as u16,
            self.tx.clone(),
            self.hwnd,
        )?;
        let pid = pty.child_pid();
        let pane = TerminalPane::new(cols, rows, self.scrollback);
        self.tab_map.insert(
            id,
            Tab { id, pane, pty, title: self.shell_name.clone(), osc_title: None, shell_name: self.shell_name.clone() },
        );
        self.tabs.push(id);
        self.pids.insert(pid, id);
        self.matrix.add(id.0 as usize);
        self.focus(id);
        Ok(id)
    }

    /// Close a tab: shut down its PTY, drop it from the matrix/maps, and move
    /// focus to the neighbor if the active tab was closed.
    pub fn close_tab(&mut self, id: TabId) {
        let Some(mut tab) = self.tab_map.remove(&id) else { return };
        let pid = tab.pty.child_pid();
        self.pids.remove(&pid);
        tab.pty.shutdown();

        // Capture the pre-removal order and active id for the pure neighbor
        // helper, then remove from the matrix.
        let pre_order = self.matrix.order.clone();
        let was_active = self.active;
        self.matrix.remove(id.0 as usize);
        self.tabs.retain(|t| *t != id);
        if was_active == Some(id) {
            self.active = next_active_after_removal(&pre_order, was_active.map(|a| a.0 as usize), id.0 as usize)
                .map(|v| TabId(v as u32));
        }
    }

    /// Close the tab whose child process has `pid`.
    pub fn close_tab_by_pid(&mut self, pid: u32) {
        if let Some(id) = self.tab_for_pid(pid) {
            self.close_tab(id);
        }
    }

    /// The tab owning the child process `pid`, if any.
    pub fn tab_for_pid(&self, pid: u32) -> Option<TabId> {
        self.pids.get(&pid).copied()
    }

    /// Focus `id` (no-op when the tab does not exist).
    pub fn focus(&mut self, id: TabId) {
        if self.tab_map.contains_key(&id) {
            self.active = Some(id);
        }
    }

    /// Move focus one step through the matrix toward `dir`.
    pub fn navigate(&mut self, dir: MoveDir) {
        let Some(active) = self.active else { return };
        if let Some(next) = self.matrix.navigate(active.0 as usize, dir) {
            self.active = Some(TabId(next as u32));
        }
    }

    /// Move the active tab one step toward `dir` (reordering the matrix).
    pub fn move_tab(&mut self, dir: MoveDir) {
        let Some(active) = self.active else { return };
        self.matrix.move_tab(active.0 as usize, dir);
    }

    /// Move a specific tab one step toward `dir` (used by tab-bar dragging).
    pub fn move_tab_id(&mut self, id: TabId, dir: MoveDir) {
        self.matrix.move_tab(id.0 as usize, dir);
    }

    /// The active tab, mutably.
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        let id = self.active?;
        self.tab_map.get_mut(&id)
    }

    /// The active tab's pane (read-only, for the renderer).
    pub fn active_pane(&self) -> Option<&TerminalPane> {
        let id = self.active?;
        self.tab_map.get(&id).map(|t| &t.pane)
    }

    /// The active tab id.
    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    /// Number of open tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// The child pid of a tab (used by the App to inherit its cwd).
    pub fn pty_pid(&self, id: TabId) -> Option<u32> {
        self.tab_map.get(&id).map(|t| t.pty.child_pid())
    }

    /// Feed PTY output to the tab's pane, write back any emulation requests
    /// (the CPR/DSR reply `ESC[1;1R` — skipping this hangs the shell at a blank
    /// prompt), and refresh the title when the OSC title changes.
    pub fn on_data(&mut self, id: TabId, bytes: &[u8]) {
        let Some(tab) = self.tab_map.get_mut(&id) else { return };
        tab.pane.feed(bytes);
        for text in tab.pane.take_pty_writes() {
            let _ = tab.pty.write(text.as_bytes());
        }
        let new_osc = tab.pane.title();
        if new_osc != tab.osc_title {
            tab.osc_title = new_osc;
            tab.title = pick_title(tab.osc_title.as_deref(), None, &tab.shell_name);
        }
    }

    /// Throttled title refresh: every [`TITLE_POLL_MS`] recompute each tab's
    /// display title from `OSC > foreground child process name > shell name`.
    /// Returns true when any title actually changed.
    pub fn poll_titles(&mut self) -> bool {
        let now = Instant::now();
        if now.duration_since(self.last_title_poll).as_millis() < TITLE_POLL_MS {
            return false;
        }
        self.last_title_poll = now;
        let mut changed = false;
        let ids: Vec<TabId> = self.tabs.clone();
        for id in ids {
            let Some(pid) = self.tab_map.get(&id).map(|t| t.pty.child_pid()) else { continue };
            let child = foreground_child_name(pid);
            let Some(tab) = self.tab_map.get_mut(&id) else { continue };
            let new_title = pick_title(tab.osc_title.as_deref(), child.as_deref(), &tab.shell_name);
            if new_title != tab.title {
                tab.title = new_title;
                changed = true;
            }
        }
        changed
    }

    /// Tab-bar items in matrix order (the App maps them to cell rects).
    pub fn tab_bar_items(&self) -> Vec<TabBarItem> {
        let active = self.active;
        self.matrix
            .order
            .iter()
            .map(|&id_usize| {
                let id = TabId(id_usize as u32);
                match self.tab_map.get(&id) {
                    Some(t) => TabBarItem {
                        id: t.id.0 as usize,
                        title: t.title.clone(),
                        active: Some(id) == active,
                    },
                    // A tab id in the matrix with no backing tab (shouldn't
                    // happen; the manager keeps them in sync).
                    None => TabBarItem { id: id_usize, title: String::new(), active: false },
                }
            })
            .collect()
    }

    /// Recompute `matrix.fixed` from the client size. Driven by `App::relayout()`
    /// — no longer by the tab count, so tabs never stretch to fill a row.
    pub fn update_matrix_fixed(&mut self, client_w: f32, client_h: f32) {
        self.matrix.fixed = fixed_for(self.matrix.dock, client_w, client_h, self.tab_max_width).max(1);
    }
}

/// Pure: the `matrix.fixed` count (tabs per row / per column) for a dock +
/// client size + max tab width. Top/Bottom: per row = `floor(bar width /
/// tab_max_width)`; Left/Right: per column = `floor(bar height /
/// TAB_BAR_ROW_H)`. Always at least 1.
pub fn fixed_for(dock: Dock, client_w: f32, client_h: f32, tab_max_width: f32) -> usize {
    match dock {
        Dock::Top | Dock::Bottom => (client_w / tab_max_width.max(1.0)).floor().max(1.0) as usize,
        Dock::Left | Dock::Right => (client_h / crate::tabs::bar::TAB_BAR_ROW_H).floor().max(1.0) as usize,
    }
}

/// The display-title priority: OSC title > foreground child process name >
/// shell name. An empty OSC title falls through to the child / shell.
pub fn pick_title(osc: Option<&str>, child: Option<&str>, shell: &str) -> String {
    osc.filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| child.map(|s| s.to_string()))
        .unwrap_or_else(|| shell.to_string())
}

/// The new active tab after `removed` (a tab id) is dropped from `order`.
///
/// `order` is the PRE-removal order (the removed id is still in it). When the
/// active tab was NOT the removed one, it stays active. When it WAS removed,
/// the tab that takes its place becomes active — the successor at the removed
/// position, clamped to the last element when the removed tab was last.
pub fn next_active_after_removal(
    order: &[usize],
    active: Option<usize>,
    removed: usize,
) -> Option<usize> {
    let Some(i) = order.iter().position(|x| *x == removed) else {
        return active;
    };
    if active != Some(removed) {
        return active;
    }
    let post: Vec<usize> = order.iter().copied().filter(|x| *x != removed).collect();
    if post.is_empty() {
        return None;
    }
    // The successor sits at the removed tab's old position, clamped to the
    // last element when the removed tab was last.
    let j = i.min(post.len() - 1);
    Some(post[j])
}

/// The basename of a shell command path ("cmd" → "cmd", "C:\\...\\node.exe" →
/// "node.exe"). Extensions are kept: the tab title shows "node.exe", not "node".
fn shell_basename(command: &str) -> String {
    command
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(command)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_title_priority() {
        // OSC > child > shell.
        assert_eq!(pick_title(Some("my-app"), Some("node.exe"), "cmd"), "my-app");
        assert_eq!(pick_title(None, Some("node.exe"), "cmd"), "node.exe");
        assert_eq!(pick_title(None, None, "cmd"), "cmd");
        // An empty OSC title falls through.
        assert_eq!(pick_title(Some(""), Some("node.exe"), "cmd"), "node.exe");
        assert_eq!(pick_title(Some(""), None, "cmd"), "cmd");
    }

    #[test]
    fn next_active_keeps_active_when_other_tab_removed() {
        // Removing a non-active tab leaves the active one in place.
        assert_eq!(next_active_after_removal(&[0, 1, 2], Some(1), 0), Some(1));
    }

    #[test]
    fn next_active_activates_successor_when_active_removed() {
        // order [0,1,2], active 1, remove 1 → the tab now at index 1 (2).
        assert_eq!(next_active_after_removal(&[0, 1, 2], Some(1), 1), Some(2));
    }

    #[test]
    fn next_active_activates_predecessor_when_last_removed() {
        // order [0,1,2], active 2, remove 2 (the last) → its predecessor (1).
        assert_eq!(next_active_after_removal(&[0, 1, 2], Some(2), 2), Some(1));
    }

    #[test]
    fn next_active_with_real_ids() {
        // Ids need not equal indices: remove 7 (index 1); 12 takes its place.
        assert_eq!(next_active_after_removal(&[3, 7, 12], Some(7), 7), Some(12));
        // Removing the last of a longer order clamps to the new last element.
        assert_eq!(next_active_after_removal(&[3, 7, 12, 20], Some(20), 20), Some(12));
    }

    #[test]
    fn next_active_last_remaining_is_none() {
        assert_eq!(next_active_after_removal(&[5], Some(5), 5), None);
    }

    #[test]
    fn shell_basename_variants() {
        assert_eq!(shell_basename("cmd"), "cmd");
        assert_eq!(shell_basename("C:\\Windows\\System32\\cmd.exe"), "cmd.exe");
        assert_eq!(shell_basename("/usr/bin/pwsh"), "pwsh");
    }

    #[test]
    fn fixed_for_adapts_to_client_size() {
        use crate::config::model::Dock;
        // Top/Bottom: per row = floor(bar width / tab_max_width).
        assert_eq!(fixed_for(Dock::Top, 1920.0, 1080.0, 180.0), 10);
        assert_eq!(fixed_for(Dock::Bottom, 1920.0, 1080.0, 180.0), 10);
        assert_eq!(fixed_for(Dock::Top, 1280.0, 720.0, 180.0), 7);
        assert_eq!(fixed_for(Dock::Top, 400.0, 300.0, 180.0), 2);
        assert_eq!(fixed_for(Dock::Top, 100.0, 100.0, 180.0), 1);  // minimum 1
        // Left/Right: per column = floor(bar height / TAB_BAR_ROW_H).
        assert_eq!(fixed_for(Dock::Left, 1920.0, 1080.0, 180.0), 45);
        assert_eq!(fixed_for(Dock::Left, 1920.0, 20.0, 180.0), 1); // minimum 1
    }
}
