//! Tab-title detection by walking the process tree.
//!
//! The foreground program running inside a shell is approximated as the
//! deepest descendant of the shell process (e.g. shell→node→npm → "npm").
//! Task 15 polls [`foreground_child_name`] per tab; there is no window or
//! PTY interaction here, so the tree walk is a pure function
//! ([`deepest_child_name`]) plus a thin Win32 snapshot ([`process_list`]).

/// Pure function: from a `(pid, ppid, name)` list, return the deepest leaf
/// descendant of `root` — the deepest node is necessarily a leaf, since any
/// node with children has a strictly deeper descendant. Ties at the maximum
/// depth are broken by the entry that appears later in the list. Falls back to
/// `root`'s own name when it has no children.
///
/// Returns `None` when `root` is not present in the list.
pub fn deepest_child_name(entries: &[(u32, u32, String)], root: u32) -> Option<String> {
    let root_pos = entries.iter().position(|(pid, _, _)| *pid == root)?;

    // Adjacency: children_of[i] holds the list positions of i's children.
    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (i, (_, ppid, _)) in entries.iter().enumerate() {
        if let Some(p) = entries.iter().position(|(pid, _, _)| pid == ppid) {
            children_of[p].push(i);
        }
    }

    // Breadth-first walk from root, computing depths. `usize::MAX` marks a
    // node that is not descended from root (including root's own ancestors).
    let mut depths = vec![usize::MAX; entries.len()];
    depths[root_pos] = 0;
    let mut queue = vec![root_pos];
    let mut head = 0;
    while head < queue.len() {
        let cur = queue[head];
        head += 1;
        for &child in &children_of[cur] {
            if depths[child] == usize::MAX {
                depths[child] = depths[cur] + 1;
                queue.push(child);
            }
        }
    }

    // Pick the deepest node. Iterating in list order and replacing on `>=`
    // means an equal-depth entry found later replaces the earlier one
    // ("同深度取列表中靠后者").
    let mut best: Option<usize> = None;
    let mut best_depth = 0usize;
    for (i, &depth) in depths.iter().enumerate() {
        if depth == usize::MAX {
            continue;
        }
        match best {
            None => {
                best = Some(i);
                best_depth = depth;
            }
            Some(_) if depth >= best_depth => {
                best = Some(i);
                best_depth = depth;
            }
            Some(_) => {}
        }
    }

    best.map(|i| entries[i].2.clone())
}

/// Enumerate every running process via the toolhelp snapshot API, returning
/// `(pid, ppid, exe_name)`.
pub fn process_list() -> Vec<(u32, u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                out.push((
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..name_len]),
                ));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        out
    }
}

/// The foreground program name for a shell: the deepest leaf descendant of
/// `shell_pid`, or the shell's own name when it has no children (handled
/// inside [`deepest_child_name`]). Returns `None` only when the shell itself
/// is not found in the current process list.
pub fn foreground_child_name(shell_pid: u32) -> Option<String> {
    deepest_child_name(&process_list(), shell_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepest_child_selection() {
        let entries = vec![
            (100, 0, "cmd.exe".to_string()),
            (101, 100, "node.exe".to_string()),
            (102, 101, "npm.exe".to_string()),
        ];
        assert_eq!(
            deepest_child_name(&entries, 100),
            Some("npm.exe".to_string())
        );
    }

    #[test]
    fn no_child_falls_back_to_root_name() {
        let entries = vec![(100, 0, "cmd.exe".to_string())];
        assert_eq!(
            deepest_child_name(&entries, 100),
            Some("cmd.exe".to_string())
        );
    }

    #[test]
    fn missing_root_is_none() {
        assert_eq!(deepest_child_name(&[], 999), None);
    }

    #[test]
    fn same_depth_prefers_later_entry() {
        // 100 spawns 101 and 102; both sit at depth 1, so the later list
        // entry (102) wins per the "同深度取列表中靠后者" rule.
        let entries = vec![
            (100, 0, "cmd.exe".to_string()),
            (101, 100, "node.exe".to_string()),
            (102, 100, "python.exe".to_string()),
        ];
        assert_eq!(
            deepest_child_name(&entries, 100),
            Some("python.exe".to_string())
        );
    }

    #[test]
    fn root_whose_parent_is_in_list_is_self_rooted() {
        // 200 is an ancestor of 100; rooting the tree at 100 must ignore 200
        // and still fall back to 100's own name (it has no children).
        let entries = vec![
            (200, 0, "explorer.exe".to_string()),
            (100, 200, "cmd.exe".to_string()),
        ];
        assert_eq!(
            deepest_child_name(&entries, 100),
            Some("cmd.exe".to_string())
        );
    }
}
