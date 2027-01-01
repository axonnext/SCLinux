//! Remove reviewed files for good, on several threads. Every file is still
//! opened by itself, compared with its review and removed through the folder
//! that it is in. Only the waiting is shared.
use super::*;
use crate::Core::threads::{self, Lanes};

/// Files that one thread removes at a time.
const BATCH: usize = 32;

/// Where the files are, and how far the cleanup may go.
pub(super) struct Location<'a> {
    pub(super) rule: &'a Rule,
    pub(super) cancel: &'a AtomicBool,
    pub(super) include_readonly_caches: bool,
}

/// Do `work` for each item in a folder. The results are in the order of the
/// items.
pub(super) fn each<T: Sync, R: Send>(
    folder: &Path,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let mut lanes = Lanes::default();
    let lane = lanes.drive(folder);
    let batches: Vec<_> = items.chunks(BATCH).collect();
    threads::map_lanes(
        lanes.media,
        batches.len(),
        |_| lane,
        |batch| batches[batch].iter().map(&work).collect::<Vec<_>>(),
    )
    .into_iter()
    .flatten()
    .collect()
}

/// Folders by their depth, the innermost first. None of them is inside
/// another one of the same level, so they don't have to wait for each other.
pub(super) fn levels<'a>(folders: impl Iterator<Item = &'a Entry>) -> Vec<Vec<&'a Entry>> {
    let depth = |entry: &Entry| entry.path.components().count();
    let mut folders: Vec<_> = folders.map(|folder| (depth(folder), folder)).collect();
    folders.sort_by_key(|&(depth, _)| std::cmp::Reverse(depth));
    let mut levels: Vec<(usize, Vec<&'a Entry>)> = Vec::new();
    for (depth, folder) in folders {
        match levels.last_mut() {
            Some((last, level)) if *last == depth => level.push(folder),
            _ => levels.push((depth, vec![folder])),
        }
    }
    levels.into_iter().map(|(_, level)| level).collect()
}

pub(super) fn files(
    location: &Location<'_>,
    entries: &[Entry],
    progress: Option<&Progress>,
) -> Vec<Result<(), Explanation>> {
    let &Location {
        rule,
        cancel,
        include_readonly_caches,
    } = location;
    if rule.action == Action::OwnFiles {
        // These only ever go to the Trash.
        return vec![Err(GUARD); entries.len()];
    }
    each(&rule.path, entries, |entry| {
        if stopped(cancel) {
            return Err(CANCELLED);
        }
        let result = inspect_live(rule, entry, false, include_readonly_caches);
        if let Some(p) = progress {
            p.advance(1);
        }
        result.map_err(|e| removal_failure(&e, cancel))
    })
}

/// Remove folders that this cleanup emptied, the innermost first. `touched`
/// holds the folders that something was removed from. Folders which still
/// contain new, busy or excluded files stay. Returns whether a read-only
/// folder was kept.
pub(super) fn folders<'a>(
    location: &Location<'_>,
    dirs: &'a [Entry],
    touched: &mut HashSet<&'a Path>,
) -> bool {
    let inside = dirs.iter().filter(|dir| {
        dir.path != location.rule.path && catalog::removes_folder(location.rule, &dir.path)
    });
    let mut kept_readonly = false;
    for level in levels(inside) {
        if stopped(location.cancel) {
            break;
        }
        // Somebody made this folder read-only. That isn't a cache file's own
        // setting, so it stays as it is.
        let (kept, level): (Vec<_>, Vec<_>) = level
            .into_iter()
            .filter(|dir| touched.remove(dir.path.as_path()))
            .partition(|dir| dir.stamp.readonly && !catalog::makes_read_only(location.rule));
        kept_readonly |= !kept.is_empty();
        let removed = each(&location.rule.path, &level, |dir| {
            !stopped(location.cancel) && inspect_live(location.rule, dir, false, false).is_ok()
        });
        for (dir, removed) in level.into_iter().zip(removed) {
            if removed && let Some(parent) = dir.path.parent() {
                touched.insert(parent);
            }
        }
    }
    kept_readonly
}
