//! The only path from a disk scan to a destructive operation.
//! Saved scan reports contain summaries and cannot construct a live review.
pub(crate) mod chosen;
pub(crate) mod compact;
pub(crate) mod duplicates;
pub(crate) mod fs_guard;
mod listing;
mod measure;
pub mod progress;
mod remove;
mod trashing;
pub(crate) mod uninstalled;
mod whole;
pub(crate) use measure::of_system;
use measure::{Measured, Walk};
#[cfg(test)]
use measure::{inventory_outside_protected_directories, managed_size};
use progress::Progress;
use trashing::Destination;

use crate::Core::administrator;
use crate::Core::catalog::{self, Action, Rule};
use crate::Core::localise::{diagnostic, t};
use crate::Core::platform;
use crate::Core::spacemap::{
    Entry as ScanEntry, Frame, hold_directories, revalidate_directories, safe_display,
};

use fs_guard::{Identity, Stamp, look, regular_absolute, take};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Debug)]
enum Review {
    Demo,
    System,
    Trash {
        live: bool,
        /// False when the Trash could not be listed during the scan. That is
        /// not an empty one, and nothing can be selected until it is listed.
        listed: bool,
        items: Vec<platform::TrashItem>,
    },
    Files {
        reviewed: Box<Rule>,
        protected: ProtectedDirectories,
        root: Stamp,
        readonly_files: u64,
        entries: Vec<Entry>,
        dirs: Vec<Entry>,
    },
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub rule: Rule,
    pub bytes: u64,
    pub files: u64,
    review: Arc<Review>,
}

fn trash_bytes(items: &[platform::TrashItem]) -> u64 {
    // A folder may have no size property. Its item count and identity still
    // participate in the review, but it cannot contribute an estimated size.
    items
        .iter()
        .filter_map(|item| item.bytes)
        .fold(0, u64::saturating_add)
}

impl Finding {
    fn from_trash_items(rule: Rule, items: Vec<platform::TrashItem>, live: bool) -> Self {
        Self {
            rule,
            bytes: trash_bytes(&items),
            files: items.len() as u64,
            review: Arc::new(Review::Trash {
                live,
                listed: true,
                items,
            }),
        }
    }

    /// A Trash whose listing failed or changed during the scan. Reopening it
    /// lists the Trash again. It never persists or selects an item.
    pub(crate) fn unlisted_trash(rule: Rule) -> Self {
        Self {
            rule,
            bytes: 0,
            files: 0,
            review: Arc::new(Review::Trash {
                live: true,
                listed: false,
                items: Vec::new(),
            }),
        }
    }

    /// Whether the scan could list the Trash. Other rows count as listed.
    pub(crate) fn trash_listed(&self) -> bool {
        !matches!(self.review.as_ref(), Review::Trash { listed: false, .. })
    }

    pub(crate) fn trash_items(&self) -> &[platform::TrashItem] {
        match self.review.as_ref() {
            Review::Trash { items, .. } => items,
            _ => &[],
        }
    }

    /// Freeze either a refreshed listing or the exact checked subset. Only
    /// what a live scan found can ever be deleted.
    pub(crate) fn with_trash_items(&self, items: Vec<platform::TrashItem>) -> Self {
        let live = matches!(self.review.as_ref(), Review::Trash { live: true, .. });
        Self::from_trash_items(self.rule.clone(), items, live)
    }

    /// The space that the exact files in this review take up. What other
    /// programs remove is an estimate, which cannot fund a cleanup plan.
    pub(crate) fn allocated_bytes(&self) -> Option<u64> {
        match self.review.as_ref() {
            Review::Files { .. } | Review::Demo => Some(self.bytes),
            Review::System | Review::Trash { .. } => None,
        }
    }

    pub fn readonly_files(&self) -> u64 {
        match self.review.as_ref() {
            Review::Files { readonly_files, .. } => *readonly_files,
            Review::Demo | Review::System | Review::Trash { .. } => 0,
        }
    }

    pub fn demo(rule: Rule, bytes: u64, files: u64) -> Self {
        Self {
            rule,
            bytes,
            files,
            review: Arc::new(Review::Demo),
        }
    }
}

/// Private, display-only information for the current cleanup. It never leads
/// to a file, and never becomes part of scan reports or shared cards.
#[derive(Clone, Debug)]
pub struct SkippedItem {
    /// What the entry is headed with: a path's own name, or a whole label.
    pub title: String,
    pub name: String,
    pub reason: &'static str,
    pub advice: &'static str,
}

type Explanation = (&'static str, &'static str);
const RETRY: &str = "Scan again to review it.";
const RECHECK: &str = "Leave it alone unless a new scan offers it for review.";
const CHECK_TRASH: &str = "Check the Trash and scan again before retrying.";
const CANCELLED: Explanation = ("Cleanup was stopped.", RETRY);
const GUARD: Explanation = ("The location could not be verified.", RECHECK);
const CHANGED: Explanation = ("The item changed or is no longer eligible.", RECHECK);
const UNKNOWN_TRASH: Explanation = ("Removal could not be verified.", CHECK_TRASH);
const RETAINED_TRASH: Explanation = ("The item is still in the Trash.", CHECK_TRASH);
const NOT_ALLOWED: Explanation = (
    "This takes the rights of an administrator.",
    "Clean it again and enter the password.",
);
const MANAGED: Explanation = (
    "The system action failed.",
    "Use the app or your system’s own tools to review this action.",
);

fn file_failure(error: &io::Error) -> Explanation {
    match error.kind() {
        io::ErrorKind::ResourceBusy | io::ErrorKind::ExecutableFileBusy => (
            "The file is in use.",
            "Close the app using it, then scan again.",
        ),
        io::ErrorKind::NotFound => (
            "The item is no longer here.",
            "No action is needed. Scan again to refresh the list.",
        ),
        io::ErrorKind::PermissionDenied => (
            "Access was denied.",
            "Leave it in place. Do not override its permissions.",
        ),
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => CHANGED,
        _ => ("The operation failed.", RETRY),
    }
}

fn trash_display(item: &platform::TrashItem) -> String {
    if item.original_folder.is_empty() {
        item.name.clone()
    } else {
        // For display only. No filesystem operation ever consumes this string.
        format!(
            "{}/{}",
            item.original_folder.trim_end_matches('/'),
            item.name
        )
    }
}

#[derive(Default, Debug)]
pub struct Outcome {
    pub recovered: Vec<crate::Core::history::Recovery>,
    pub removed: u64,
    /// What the permanently removed files took up. Those in the Trash still do.
    pub bytes: u64,
    pub trashed_bytes: u64,
    pub trashed_files: u64,
    pub handoffs: u64,
    pub system_actions: u64,
    pub skipped: u64,
    pub skips: Vec<SkippedItem>,
    pub messages: Vec<String>,
    pub repacked: Option<Repacked>,
}

/// What was done with files that are all still there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Change {
    /// The drive stores them in less space.
    #[default]
    Compressed,
    /// It stores them as before again.
    Unpacked,
    /// Copies became other names for one file.
    Linked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Repacked {
    pub change: Change,
    pub files: u64,
    /// The space that this freed, or took up again.
    pub bytes: u64,
}

impl Repacked {
    pub(crate) fn none(change: Change) -> Self {
        Self {
            change,
            files: 0,
            bytes: 0,
        }
    }
}

impl Outcome {
    /// A path is headed by its own name, with the full path beside it.
    fn skip(&mut self, name: String, explanation: Explanation) {
        let title = crate::Core::spacemap::leaf(&name).to_owned();
        self.record_skip(title, name, explanation);
    }

    /// A label is shown whole, even if a Steam game's name contains a slash.
    fn skip_label(&mut self, label: String, explanation: Explanation) {
        self.record_skip(label.clone(), label, explanation);
    }

    fn record_skip(&mut self, title: String, name: String, (reason, advice): Explanation) {
        // Untrusted file names must not inject extra rows or reorder the log.
        self.skips.push(SkippedItem {
            title: safe_display(&title),
            name: safe_display(&name),
            reason,
            advice,
        });
        self.skipped += 1;
    }

    fn skip_entries(&mut self, entries: &[Entry], explanation: Explanation) {
        for entry in entries {
            self.skip(entry.path.to_string_lossy().into_owned(), explanation);
        }
    }

    fn skip_row(&mut self, row: &Finding, explanation: Explanation) {
        match row.review.as_ref() {
            Review::Files { entries, .. } => self.skip_entries(entries, explanation),
            Review::Trash { items, .. } if !items.is_empty() => {
                for item in items {
                    self.skip(trash_display(item), explanation);
                }
            }
            Review::Demo if row.rule.action.removes_files() && row.files > 1 => {
                let label = row.rule.display_label();
                for n in 1..=row.files {
                    self.skip_label(format!("{label} · {n}"), explanation);
                }
            }
            _ => self.skip_label(row.rule.display_label(), explanation),
        }
    }

    pub(crate) fn skip_cancelled(&mut self, row: &Finding) {
        self.skip_row(row, CANCELLED);
    }

    pub fn permanently_removed_files(&self) -> u64 {
        self.removed.saturating_sub(self.trashed_files)
    }
}

fn stopped(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

fn old_enough(when: SystemTime, days: u64) -> bool {
    if days == 0 {
        return true;
    }
    SystemTime::now()
        .duration_since(when)
        .is_ok_and(|elapsed| elapsed >= Duration::from_secs(days.saturating_mul(86_400)))
}

fn unsafe_root(path: &Path) -> bool {
    !regular_absolute(path) || path.parent().is_none()
}

/// Whether a file was made or changed too recently for its rule.
fn recent(stamp: &Stamp, rule: &Rule) -> bool {
    !old_enough(stamp.modified, rule.min_age_days)
}

fn eligible_file(stamp: &Stamp, rule: &Rule, include_readonly_caches: bool) -> bool {
    if stamp.link {
        // Only the link goes, and never what it leads to.
        return catalog::takes_links(rule) && !recent(stamp, rule);
    }
    stamp.ordinary
        && (rule.group != catalog::CUSTOM || stamp.bytes >= rule.min_bytes)
        && (!stamp.readonly
            || (stamp.readonly_cache_file()
                && ((include_readonly_caches && rule.action == Action::Cache)
                    || catalog::makes_read_only(rule))))
        && !recent(stamp, rule)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProtectedDirectories {
    installation: Identity,
    data: Identity,
}

impl ProtectedDirectories {
    fn contains(&self, id: &Identity) -> bool {
        self.installation == *id || self.data == *id
    }
}

fn directory_identity(path: &Path) -> io::Result<Identity> {
    let dir = look(path)?;
    if !dir.directory {
        return Err(changed());
    }
    Ok(dir.id)
}

fn protected_directories() -> io::Result<ProtectedDirectories> {
    use crate::Core::storage;

    let exe = std::env::current_exe()?.canonicalize()?;
    let installation = directory_identity(exe.parent().ok_or_else(changed)?)?;
    if administrator::is_this() {
        // The data of the account is nowhere near the places of the system.
        let data = installation.clone();
        return Ok(ProtectedDirectories { installation, data });
    }
    let data = directory_identity(&storage::app_dir()?)?;
    Ok(ProtectedDirectories { installation, data })
}

#[cfg(test)]
fn inventory(
    rule: Rule,
    cancel: &AtomicBool,
    known: &mut measure::Known,
    progress: Option<&Progress>,
    include_readonly_caches: bool,
) -> Option<Finding> {
    inventory_outside_protected_directories(
        rule,
        cancel,
        known,
        progress,
        include_readonly_caches,
        &protected_directories().ok()?,
    )
}

fn scan_setup(
    catalogue: Option<Vec<Rule>>,
    progress: Option<&Progress>,
    identify: impl FnOnce() -> io::Result<ProtectedDirectories>,
) -> Option<(Vec<Rule>, Option<ProtectedDirectories>)> {
    let Some(rules) = catalogue else {
        if let Some(p) = progress {
            p.fail("Could not find the cleanup locations. Scan again.");
        }
        return None;
    };
    // Interactive scans must not present partial results as a successful review.
    // Without a progress viewer retain the existing managed-only fallback. The
    // inventory below still requires both verified directories for every removable rule.
    let mut protected = None;
    if rules.iter().any(|r| r.action.removes_files()) {
        protected = identify().ok();
        if protected.is_none()
            && let Some(p) = progress
        {
            p.fail("Could not verify the SpaceClarity folder. Scan again.");
            return None;
        }
    }
    if let Some(p) = progress {
        p.prepare(rules.iter().map(|r| (r.group.as_str(), 1)));
    }
    Some((rules, protected))
}

/// How far a scan got. A failed, partial or stopped scan must never look like
/// a complete one that found nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    /// Every location was checked.
    Complete,
    /// Some locations could not be checked. The findings cover the rest.
    Partial,
    /// The cleanup locations could not be found or checked at all.
    Failed,
    /// Stopped before every location was checked.
    Cancelled,
}

pub struct Scan {
    pub findings: Vec<Finding>,
    pub status: ScanStatus,
    /// Locations that were read and have nothing to clean.
    pub empty: Vec<PathBuf>,
    /// Categories that may be missing something, because a folder from
    /// Settings couldn't be searched. That doesn't make the scan incomplete.
    pub gaps: Vec<&'static str>,
}

/// An empty Trash has no row. A listing that failed or changed keeps the row,
/// so the review can list the Trash again instead of hiding it.
fn trash_row(
    rule: Rule,
    listing: io::Result<(Vec<platform::TrashItem>, (u64, u64))>,
    stopped: bool,
) -> Option<Finding> {
    match listing {
        Ok((items, (_, count))) if items.len() as u64 == count => {
            (!items.is_empty()).then(|| Finding::from_trash_items(rule, items, true))
        }
        _ if stopped => None,
        _ => Some(Finding::unlisted_trash(rule)),
    }
}

/// Decide a scan's status from what happened to its locations. `partly` is for
/// locations that were left out without a viewer.
fn scan_status(stopped: bool, discovered: bool, partly: bool) -> ScanStatus {
    if stopped {
        ScanStatus::Cancelled
    } else if !discovered {
        ScanStatus::Failed
    } else if partly {
        ScanStatus::Partial
    } else {
        ScanStatus::Complete
    }
}

fn scan_mode(
    cancel: &AtomicBool,
    weekly: bool,
    progress: Option<&Progress>,
    include_readonly_caches: bool,
    projects: &catalog::ScanScope,
) -> Scan {
    // Only the interactive scanner supplies progress. CLI and weekly scans
    // run at full speed, as do cleanup and Disk Atlas.
    let pace = progress.map(|_| progress::ScanPace::begin());
    let mut discovered = catalog::discover_for_scan(cancel, weekly, projects);
    let gaps = discovered
        .as_mut()
        .map(|found| std::mem::take(&mut found.gaps))
        .unwrap_or_default();
    let Some((rules, protected)) =
        scan_setup(discovered.map(|d| d.rules), progress, protected_directories)
    else {
        return Scan {
            findings: Vec::new(),
            status: scan_status(stopped(cancel), false, false),
            empty: Vec::new(),
            gaps,
        };
    };
    // Without a viewer, removable locations are left out when the
    // SpaceClarity folder can't be verified.
    let partly = protected.is_none() && rules.iter().any(|r| r.action.removes_files());
    if let Some(p) = progress {
        p.note_gaps(&gaps);
    }
    let total = rules.len();
    if total == 0
        && let Some(clock) = &pace
    {
        clock.checkpoint(0, 0, cancel);
    }
    let locations = measure::Locations::new(
        &rules,
        protected.as_ref(),
        cancel,
        progress,
        include_readonly_caches,
    );
    let mut rows = Vec::new();
    let mut empty = Vec::new();
    let mut known = HashSet::new();
    // Several locations are read at once. They are shown and put together one
    // after the other, in the order of the catalogue. Returns false once the
    // scan was stopped.
    let mut settle = |index: usize, next: &mut dyn FnMut() -> Option<Measured>| {
        if stopped(cancel) {
            return false;
        }
        let rule = &rules[index];
        if let Some(p) = progress {
            p.start(&rule.group, &rule.display_label());
        }
        locations.show(index);
        let Some(measured) = next() else {
            return false;
        };
        if matches!(measured, measure::Measured::Empty) {
            empty.push(rule.path.clone());
        }
        let row = measure::finding(
            rule.clone(),
            measured,
            &mut known,
            protected.as_ref(),
            stopped(cancel),
        );
        if let (Some(p), Some(clock)) = (progress, &pace) {
            // Keep the active row and its measured value visible until this
            // location's checkpoint. Others are being read in the meantime.
            let bytes = row.as_ref().map_or(0, |f| f.bytes);
            p.settled(bytes);
            if !clock.checkpoint(index + 1, total, cancel) {
                return false;
            }
            p.finish_location(index as u64 + 1, bytes);
        }
        rows.extend(row);
        true
    };
    let finished = locations.read(weekly, |next| (0..total).all(|index| settle(index, next)));
    Scan {
        findings: rows,
        status: scan_status(!finished || stopped(cancel), true, partly),
        empty,
        gaps,
    }
}

/// Which of these places are not there any more. The path is looked up one
/// folder at a time, never through a link and never on a network drive.
pub fn gone(places: Vec<PathBuf>) -> Vec<PathBuf> {
    let missing = |place: &PathBuf| {
        if !catalog::local_volume(place) {
            return false;
        }
        let mut folders: Vec<_> = place.ancestors().collect();
        folders.reverse();
        for folder in folders {
            match fs::symlink_metadata(folder) {
                Ok(meta) if !meta.is_symlink() => (),
                Ok(_) => return false,
                Err(e) => return e.kind() == io::ErrorKind::NotFound,
            }
        }
        false
    };
    places.into_iter().filter(missing).collect()
}

pub fn scan(cancel: &AtomicBool, projects: &catalog::ScanScope) -> Scan {
    scan_mode(cancel, false, None, false, projects)
}
pub fn scan_with_progress(
    cancel: &AtomicBool,
    progress: &Progress,
    include_readonly_caches: bool,
    projects: &catalog::ScanScope,
) -> Scan {
    scan_mode(
        cancel,
        false,
        Some(progress),
        include_readonly_caches,
        projects,
    )
}
pub fn scan_weekly(cancel: &AtomicBool, projects: &catalog::ScanScope) -> Scan {
    // Only used to exclude an overlapping temporary folder. No project scan.
    scan_mode(cancel, true, None, false, projects)
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        t("Changed since scan or outside the approved location"),
    )
}

/// Delete one reviewed file or an empty folder, or move a file to the Trash.
/// It has to be exactly what was reviewed, and the rule still has to offer it.
fn inspect_live(
    root: &Rule,
    entry: &Entry,
    trash: bool,
    include_readonly_caches: bool,
) -> io::Result<()> {
    if !root.action.removes_files()
        || (trash && !(root.action.is_download() || root.action == Action::OwnFiles))
        || (root.action == Action::Leftover && !root.leftover_target())
        || (root.action == Action::System
            && (entry.stamp.directory
                || trash
                || !root
                    .system_target()
                    .is_some_and(|target| target.accepts(&root.path, &entry.path))))
        || (!entry.stamp.directory
            && (!catalog::accepts_project_file(root, &entry.path)
                || !catalog::accepts_custom(root, &entry.path)))
        || !entry.path.starts_with(&root.path)
        || !regular_absolute(&entry.path)
    {
        return Err(changed());
    }
    let held = take(&entry.path)?;
    let current = held.stamp();
    if current.id != entry.stamp.id || current.directory != entry.stamp.directory {
        return Err(changed());
    }
    if !current.directory
        && (*current != entry.stamp || !eligible_file(current, root, include_readonly_caches))
    {
        return Err(changed());
    }
    if root.action.is_download()
        && (current.bytes < root.min_bytes
            || !old_enough(catalog::last_use(&held, root.action)?, root.min_age_days))
    {
        return Err(changed());
    }
    if trash {
        // A folder only ever goes there as a whole.
        if current.directory {
            return Err(changed());
        }
        platform::trash::put(&entry.path, &held, || true)
    } else if catalog::makes_read_only(root) {
        held.remove_by_force()
    } else {
        held.remove()
    }
}

fn cleanup_failure(error: &io::Error) -> Explanation {
    if platform::has_no_trash(error) {
        return (
            "The item couldn’t be moved to the Trash.",
            "Nothing was deleted. Scan again to review your options.",
        );
    }
    file_failure(error)
}

fn removal_failure(error: &io::Error, cancel: &AtomicBool) -> Explanation {
    if stopped(cancel) {
        CANCELLED
    } else {
        cleanup_failure(error)
    }
}

// Supply the desktop callback only for an interactive cleanup. No caller
// can replace the eligibility, identity and path checks with a prompt.
#[derive(Clone, Copy)]
struct CleanupFeedback<'a> {
    progress: &'a Progress,
    confirm: fn(&str) -> bool,
}

fn confirm_without_trash(
    feedback: Option<CleanupFeedback<'_>>,
    error: &io::Error,
    path: &Path,
    bytes: u64,
    folder: bool,
) -> bool {
    feedback.is_some_and(|ui| platform::ask_without_trash(error, path, bytes, folder, ui.confirm))
}

fn clean_files(
    row: &Finding,
    rule: &Rule,
    trash_downloads: bool,
    cancel: &Arc<AtomicBool>,
    out: &mut Outcome,
    feedback: Option<CleanupFeedback<'_>>,
    include_readonly_caches: bool,
) {
    let Review::Files {
        reviewed,
        protected,
        root,
        entries,
        dirs,
        ..
    } = row.review.as_ref()
    else {
        return;
    };
    if rule_key(reviewed) != rule_key(rule)
        || (rule.action == Action::Leftover && !rule.leftover_target())
        || (rule.action == Action::System && rule.system_target().is_none())
        || !rule.action.removes_files()
        || unsafe_root(&rule.path)
        || protected_directories().as_ref().ok() != Some(protected)
    {
        out.skip_row(row, GUARD);
        return;
    }
    let whole_folder = trash_downloads && rule.action == Action::Leftover;
    if whole_folder {
        match trashing::folder(row, cancel, trashing::move_folder, |error| {
            confirm_without_trash(feedback, error, &rule.path, row.bytes, true)
        }) {
            Ok(Destination::Trashed) => {
                out.removed += row.files;
                out.trashed_files += row.files;
                out.trashed_bytes = out.trashed_bytes.saturating_add(row.bytes);
                out.messages.push(format!(
                    "{}: {}",
                    rule.display_label(),
                    t("{} file(s) moved to the Trash.").replacen(
                        "{}",
                        &crate::Core::number(row.files.into()),
                        1
                    )
                ));
                if let Some(p) = feedback {
                    p.progress.advance(row.files);
                }
                return;
            }
            Ok(Destination::ConfirmedPermanent) => {
                // Continue with the ordinary cleanup, which checks each file
                // by itself, even if everything is going to be deleted.
            }
            Err(e) => {
                out.skip_row(row, removal_failure(&e, cancel));
                return;
            }
        }
    }
    let root_stamp = match look(&rule.path) {
        Ok(stamp) => stamp,
        Err(e) => {
            out.skip_row(row, cleanup_failure(&e));
            return;
        }
    };
    if root_stamp.id != root.id
        || (whole_folder && root_stamp != *root)
        || root_stamp.directory != rule.action.directory()
        || (rule.action == Action::Leftover && root_stamp.readonly)
    {
        out.skip_row(row, GUARD);
        return;
    }
    // Only a folder as a whole is moved by a single request, further above.
    let trash = rule.action != Action::Leftover && rule.action.trashes(trash_downloads);
    let mut trashed = 0u64;
    let before = out.removed;
    let results: Vec<Result<bool, Explanation>> = if trash {
        // One file at a time, as each can lead to a question.
        let mut results = Vec::with_capacity(entries.len());
        for entry in entries {
            if stopped(cancel) {
                break;
            }
            let result = trashing::download(
                rule,
                entry,
                cancel,
                || inspect_live(rule, entry, true, false),
                |error| {
                    confirm_without_trash(feedback, error, &entry.path, entry.stamp.bytes, false)
                },
            );
            results.push(match result {
                Ok(destination) => Ok(destination == Destination::Trashed),
                Err(e) => Err(removal_failure(&e, cancel)),
            });
            if let Some(p) = feedback {
                p.progress.advance(1);
            }
        }
        results.resize_with(entries.len(), || Err(CANCELLED));
        results
    } else {
        let location = remove::Location {
            rule,
            cancel,
            include_readonly_caches,
        };
        let progress = feedback.map(|ui| ui.progress);
        // What tells a project's tool that its build is complete goes first,
        // and the weights of a model. If any of it has to stay, so does the
        // rest.
        let first = if matches!(rule.group.as_str(), catalog::PROJECTS | catalog::MODELS) {
            entries.partition_point(|entry| catalog::goes_first(rule, &entry.path))
        } else {
            0
        };
        let (first, rest) = entries.split_at(first);
        let mut results = remove::files(&location, first, progress);
        let stays = results.iter().find_map(|result| result.err());
        results.extend(match stays {
            Some(reason) => {
                if let Some(progress) = progress {
                    progress.advance(rest.len() as u64);
                }
                vec![Err(reason); rest.len()]
            }
            None => remove::files(&location, rest, progress),
        });
        results
            .into_iter()
            .map(|result| result.map(|()| false))
            .collect()
    };
    // An empty sibling was never part of the byte/file selection. Only
    // prune a directory after this operation removed one of its children.
    let mut touched_dirs = HashSet::<&Path>::new();
    for (entry, result) in entries.iter().zip(results) {
        match result {
            Ok(was_trashed) => {
                out.removed += 1;
                if let Some(parent) = entry.path.parent() {
                    touched_dirs.insert(parent);
                }
                if was_trashed {
                    trashed += 1;
                    out.trashed_files += 1;
                    out.trashed_bytes = out.trashed_bytes.saturating_add(entry.stamp.bytes);
                } else {
                    out.bytes = out.bytes.saturating_add(entry.stamp.bytes);
                }
            }
            Err(explanation) => out.skip(entry.path.to_string_lossy().into_owned(), explanation),
        }
    }
    if trashed > 0 {
        out.messages.push(format!(
            "{}: {}",
            rule.display_label(),
            t("{} file(s) moved to the Trash.").replacen(
                "{}",
                &crate::Core::number(trashed.into()),
                1
            )
        ));
    }
    let location = remove::Location {
        rule,
        cancel,
        include_readonly_caches: false,
    };
    if remove::folders(&location, dirs, &mut touched_dirs) {
        out.messages.push(format!(
            "{}: {}",
            rule.display_label(),
            t("Read-only folders were kept.")
        ));
    }
    if stopped(cancel) {
        return;
    }
    // The folder itself goes last, and only if it is empty. A partial run, a
    // replacement or something new in it leaves it in place.
    if rule.action == Action::Leftover
        && out.removed - before == entries.len() as u64
        && touched_dirs.contains(rule.path.as_path())
    {
        let root = Entry {
            path: rule.path.clone(),
            stamp: root_stamp,
        };
        let _ = inspect_live(rule, &root, false, false);
    }
}

fn clean_managed(rule: &Rule, out: &mut Outcome) -> io::Result<()> {
    match rule.action {
        Action::Steam(app) => {
            platform::steam_uninstall(app)?;
            out.handoffs += 1;
            out.messages
                .push(t("Steam opened the uninstall request for {}.").replacen(
                    "{}",
                    &rule.display_label(),
                    1,
                ));
        }
        Action::DockerCache => {
            catalog::prune_docker_cache(rule)?;
            out.system_actions += 1;
            out.messages
                .push(t("Docker completed its build cache cleanup."));
        }
        Action::Flatpak | Action::Packages | Action::Snap => {
            catalog::old::remove(rule)?;
            out.system_actions += 1;
            out.messages
                .push(t("{} was removed.").replacen("{}", &rule.display_label(), 1));
        }
        _ => return Err(changed()),
    }
    Ok(())
}

fn reviewed_units(row: &Finding) -> u64 {
    match row.review.as_ref() {
        Review::Files { entries, .. } => entries.len() as u64,
        Review::Trash { items, .. } => (items.len() as u64).max(1),
        _ => 1,
    }
}

// Include all three live eligibility checks in the key. A matching path alone
// must never let an old review authorize a different type of cleanup.
type LiveRules<'a> = HashMap<(&'a str, &'a Path, Action), &'a Rule>;

fn rule_key(rule: &Rule) -> (&str, &Path, Action) {
    (&rule.id, &rule.path, rule.action)
}

fn clean_location(
    row: &Finding,
    rules: &LiveRules<'_>,
    trash_downloads: bool,
    cancel: &Arc<AtomicBool>,
    out: &mut Outcome,
    feedback: Option<CleanupFeedback<'_>>,
    include_readonly_caches: bool,
) {
    // A candidate must still be produced by the built-in catalogue. A
    // deserialised report, synthetic row or changed discovery target cannot authorise removal.
    if matches!(row.review.as_ref(), Review::Demo | Review::Trash { .. })
        || row.rule.action.inspect_only()
        || row.rule.action == Action::Trash
    {
        out.skip_row(row, CHANGED);
        return;
    }
    let Some(&rule) = rules.get(&rule_key(&row.rule)) else {
        out.skip_row(row, CHANGED);
        out.messages
            .push(t("{} is no longer eligible. Run a fresh scan.").replacen(
                "{}",
                &row.rule.display_label(),
                1,
            ));
        return;
    };
    match row.review.as_ref() {
        Review::Files { .. } => clean_files(
            row,
            rule,
            trash_downloads,
            cancel,
            out,
            feedback,
            include_readonly_caches,
        ),
        Review::System => {
            if let Err(e) = clean_managed(rule, out) {
                out.skip_row(row, MANAGED);
                out.messages
                    .push(format!("{}: {}", rule.display_label(), diagnostic(&e)));
            }
        }
        Review::Demo | Review::Trash { .. } => {}
    }
}

/// Process selected items in the Trash before any new ones get there.
/// Keep the original order within each partition, including in the demo.
pub(crate) fn cleanup_order(items: &[Finding]) -> impl Iterator<Item = &Finding> {
    items
        .iter()
        .filter(|row| row.rule.action == Action::Trash)
        .chain(items.iter().filter(|row| row.rule.action != Action::Trash))
}

/// Never authorise an operation from names, paths or totals alone. The
/// selected identities are compared with the Trash once more before anything
/// in it is deleted.
fn reviewed_trash<'a>(
    row: &'a Finding,
    rules: &LiveRules<'_>,
) -> Option<&'a [platform::TrashItem]> {
    let Review::Trash {
        live: true,
        listed: true,
        items,
    } = row.review.as_ref()
    else {
        return None;
    };
    let mut ids = HashSet::new();
    (row.rule.action == Action::Trash
        && row.rule.id == "trash"
        && row.rule.path.as_os_str().is_empty()
        && rules.contains_key(&rule_key(&row.rule))
        && !items.is_empty()
        && items.len() as u64 == row.files
        && trash_bytes(items) == row.bytes
        && items
            .iter()
            .all(|item| !item.identity.is_empty() && ids.insert(item.identity.as_slice())))
    .then_some(items.as_slice())
}

pub fn clean_with_progress(
    items: &[Finding],
    trash_downloads: bool,
    cancel: &Arc<AtomicBool>,
    progress: &Progress,
    include_readonly_caches: bool,
    confirm: fn(&str) -> bool,
    projects: &catalog::ScanScope,
) -> Outcome {
    if items.is_empty() {
        return Outcome::default();
    }
    let live = catalog::discover_scoped(cancel, false, projects);
    let rules: LiveRules = live.iter().map(|r| (rule_key(r), r)).collect();
    // Linux asks for the password once, before anything is cleaned.
    let refused = if items.iter().any(|row| row.rule.of_system()) {
        administrator::connect().err()
    } else {
        None
    };
    let feedback = CleanupFeedback { progress, confirm };
    clean_selection(
        items,
        &rules,
        cancel,
        progress,
        platform::delete_trash_items,
        |row, out| {
            if !row.rule.of_system() || administrator::is_this() {
                return clean_location(
                    row,
                    &rules,
                    trash_downloads,
                    cancel,
                    out,
                    Some(feedback),
                    include_readonly_caches,
                );
            }
            match &refused {
                None => clean_elsewhere(row, cancel, progress, out),
                Some(error) => {
                    out.skip_row(row, NOT_ALLOWED);
                    let notice = diagnostic(error);
                    if !out.messages.contains(&notice) {
                        out.messages.push(notice);
                    }
                }
            }
        },
    )
}

/// Have the part of SpaceClarity that an administrator allowed clean something
/// of the system. It has its own list of such places, and checks everything
/// once more.
fn clean_elsewhere(
    row: &Finding,
    cancel: &Arc<AtomicBool>,
    progress: &Progress,
    out: &mut Outcome,
) {
    let Some(request) = Errand::new(row) else {
        out.skip_row(row, CHANGED);
        return;
    };
    match administrator::clean(request, cancel, |done| progress.advance(done)) {
        Ok(result) => result.add_to(out),
        Err(error) => {
            out.skip_row(row, removal_failure(&error, cancel));
            out.messages.push(format!(
                "{}: {}",
                row.rule.display_label(),
                diagnostic(&error)
            ));
        }
    }
}

/// A reviewed entry, as it goes to the part that runs as an administrator.
/// None of it allows anything by itself.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Errand {
    id: String,
    path: PathBuf,
    files: u64,
    bytes: u64,
    /// `None` for what another program removes.
    review: Option<ErrandFiles>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct ErrandFiles {
    root: Stamp,
    entries: Vec<(PathBuf, Stamp)>,
    dirs: Vec<(PathBuf, Stamp)>,
}

impl ErrandFiles {
    /// Without names that can't be written as text. Nobody could review them.
    pub(crate) fn plain(mut self) -> Self {
        for list in [&mut self.entries, &mut self.dirs] {
            list.retain(|(path, _)| path.to_str().is_some());
        }
        self
    }
}

/// What became of it.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct ErrandResult {
    removed: u64,
    bytes: u64,
    actions: u64,
    skips: Vec<(String, String, String, String)>,
    messages: Vec<String>,
}

impl Errand {
    fn new(row: &Finding) -> Option<Self> {
        let pairs = |entries: &[Entry]| {
            let pair = |entry: &Entry| (entry.path.clone(), entry.stamp.clone());
            entries.iter().map(pair).collect()
        };
        let review = match row.review.as_ref() {
            Review::System => None,
            Review::Files {
                root,
                entries,
                dirs,
                ..
            } => Some(
                ErrandFiles {
                    root: root.clone(),
                    entries: pairs(entries),
                    dirs: pairs(dirs),
                }
                .plain(),
            ),
            Review::Demo | Review::Trash { .. } => return None,
        };
        Some(Self {
            id: row.rule.id.clone(),
            path: row.rule.path.clone(),
            files: row.files,
            bytes: row.bytes,
            review,
        })
    }

    /// Clean it with the rules that this part of SpaceClarity found itself.
    pub(crate) fn run(
        self,
        rules: &[Rule],
        cancel: &Arc<AtomicBool>,
        progress: &Progress,
    ) -> ErrandResult {
        let mut out = Outcome::default();
        let own = |rule: &&Rule| rule.id == self.id && rule.path == self.path && rule.of_system();
        let (Some(rule), Ok(protected)) = (rules.iter().find(own), protected_directories()) else {
            out.record_skip(self.id.clone(), self.id, CHANGED);
            return ErrandResult::new(out);
        };
        let entries = |pairs: Vec<(PathBuf, Stamp)>| {
            let entry = |(path, stamp)| Entry { path, stamp };
            pairs.into_iter().map(entry).collect()
        };
        let review = match self.review {
            None => Review::System,
            Some(files) => Review::Files {
                reviewed: Box::new(rule.clone()),
                protected,
                root: files.root,
                readonly_files: 0,
                entries: entries(files.entries),
                dirs: entries(files.dirs),
            },
        };
        let row = Finding {
            rule: rule.clone(),
            bytes: self.bytes,
            files: self.files,
            review: Arc::new(review),
        };
        let rules = LiveRules::from([(rule_key(rule), rule)]);
        let feedback = CleanupFeedback {
            progress,
            confirm: |_| false,
        };
        clean_location(&row, &rules, false, cancel, &mut out, Some(feedback), false);
        ErrandResult::new(out)
    }
}

impl ErrandResult {
    fn new(out: Outcome) -> Self {
        let skip = |skip: SkippedItem| {
            let (reason, advice) = (skip.reason.to_owned(), skip.advice.to_owned());
            (skip.title, skip.name, reason, advice)
        };
        Self {
            removed: out.removed,
            bytes: out.bytes,
            actions: out.system_actions,
            skips: out.skips.into_iter().map(skip).collect(),
            messages: out.messages,
        }
    }

    fn add_to(self, out: &mut Outcome) {
        out.removed += self.removed;
        out.bytes = out.bytes.saturating_add(self.bytes);
        out.system_actions += self.actions;
        out.messages.extend(self.messages);
        for (title, name, reason, advice) in self.skips {
            // Only texts that SpaceClarity has are shown.
            let text = crate::Core::localise::known;
            let explanation = text(&reason).zip(text(&advice));
            out.record_skip(title, name, explanation.unwrap_or(file_failure(&changed())));
        }
    }
}

fn clean_selection(
    items: &[Finding],
    rules: &LiveRules<'_>,
    cancel: &AtomicBool,
    progress: &Progress,
    delete_selected: impl FnOnce(
        &[platform::TrashItem],
        &AtomicBool,
    ) -> io::Result<platform::TrashRemoval>,
    mut clean_other: impl FnMut(&Finding, &mut Outcome),
) -> Outcome {
    let mut out = Outcome::default();
    // Consume this capability on the first such row, even if the call fails.
    // A duplicate row must never retry a potentially partial operation.
    let mut delete_selected = Some(delete_selected);
    progress.prepare(cleanup_order(items).map(|r| (r.rule.group.as_str(), reviewed_units(r))));
    let mut units_finished = 0;
    for (index, row) in cleanup_order(items).enumerate() {
        if stopped(cancel) {
            out.skip_cancelled(row);
            continue;
        }
        progress.start(&row.rule.group, &row.rule.display_label());
        if !progress.pace_cleanup(index + 1, items.len(), cancel) {
            out.skip_cancelled(row);
            continue;
        }
        let before = out.bytes;
        if row.rule.action == Action::Trash {
            let result = match (delete_selected.take(), reviewed_trash(row, rules)) {
                _ if stopped(cancel) => Err(io::ErrorKind::Interrupted.into()),
                // The stop request counts before each item.
                (Some(delete), Some(selected)) => delete(selected, cancel),
                _ => Err(io::ErrorKind::InvalidInput.into()),
            };
            // Stopped before the first item.
            if matches!(&result, Err(e) if e.kind() == io::ErrorKind::Interrupted) {
                out.skip_cancelled(row);
                continue;
            }
            // Never infer which items survived from an aggregate count.
            let before_skips = out.skipped;
            let mut unverified = false;
            match result {
                Ok(details)
                    if details.states.len() == row.trash_items().len()
                        && !details.states.is_empty() =>
                {
                    let mut removed = 0;
                    for (item, state) in row.trash_items().iter().zip(details.states) {
                        match state {
                            platform::TrashStatus::Removed => removed += 1,
                            platform::TrashStatus::Retained => {
                                out.skip(trash_display(item), RETAINED_TRASH)
                            }
                            platform::TrashStatus::Unverified => {
                                unverified = true;
                                out.skip(trash_display(item), UNKNOWN_TRASH)
                            }
                        }
                    }
                    if removed != 0 {
                        out.removed = out.removed.saturating_add(removed);
                        out.bytes = out.bytes.saturating_add(details.bytes);
                    }
                }
                _ => {
                    unverified = true;
                    out.skip_row(row, UNKNOWN_TRASH);
                }
            }
            let skipped = out.skipped - before_skips;
            out.messages.push(if unverified {
                format!("{} {}", t(UNKNOWN_TRASH.0), t(CHECK_TRASH))
            } else if skipped == 0 {
                t("Selected Trash items removed.")
            } else {
                t("Some Trash items could not be removed. Scan again.")
            });
        } else {
            clean_other(row, &mut out);
            // Totals of the Trash span drives and are not a path-specific regrowth baseline.
            if out.bytes > before {
                out.recovered
                    .push(crate::Core::history::Recovery::new(row, out.bytes - before));
            }
        }
        units_finished += reviewed_units(row);
        if !stopped(cancel) {
            progress.finish_location(units_finished, out.bytes.saturating_sub(before));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::threads::with_threads;

    #[test]
    fn oversized_items_need_an_explicit_answer() {
        let error = platform::no_trash_error();
        let path = Path::new("oversized.bin");
        assert!(!confirm_without_trash(None, &error, path, 8192, false));
    }
    use std::sync::atomic::AtomicU64;

    #[test]
    fn failed_discovery_is_distinct_from_an_empty_scan() {
        let p = Progress::default();
        assert!(scan_setup(None, Some(&p), || unreachable!()).is_none());
        let failed = p.snapshot();
        assert!(!failed.ready);
        assert_eq!(
            failed.error,
            Some("Could not find the cleanup locations. Scan again.")
        );
        assert!(scan_setup(Some(vec![]), Some(&p), || unreachable!()).is_some());
        let empty = p.snapshot();
        assert!(empty.ready);
        assert_eq!((empty.error, empty.total), (None, 0));
    }

    #[test]
    fn unverified_app_folder_blocks_interactive_file_inventory() {
        let p = Progress::default();
        let mut removable = trash_fixture().rule;
        removable.action = Action::Cache;
        let rules = vec![trash_fixture().rule, removable];
        let denied = || Err(io::ErrorKind::PermissionDenied.into());
        assert!(scan_setup(Some(rules.clone()), Some(&p), denied).is_none());
        let failed = p.snapshot();
        assert!(!failed.ready);
        assert_eq!(
            failed.error,
            Some("Could not verify the SpaceClarity folder. Scan again.")
        );
        let (retained, identity) = scan_setup(Some(rules), None, denied).unwrap();
        assert_eq!(retained.len(), 2);
        assert!(identity.is_none());
    }

    #[test]
    fn managed_only_scan_does_not_require_protected_directories() {
        let p = Progress::default();
        let managed = vec![trash_fixture().rule];
        assert!(scan_setup(Some(managed), Some(&p), || unreachable!()).is_some());
        let status = p.snapshot();
        assert!(status.ready);
        assert_eq!((status.error, status.total), (None, 1));
    }

    // The tests inject fake identities and deletion operations.
    fn trash_item(id: u8, bytes: Option<u64>) -> platform::TrashItem {
        platform::TrashItem {
            name: "same-name".into(),
            original_folder: "same-folder".into(),
            bytes,
            folder: Some(bytes.is_none()),
            identity: vec![id],
        }
    }

    fn trash_fixture() -> Finding {
        let mut rule = crate::Core::demo::findings()
            .into_iter()
            .find(|f| f.rule.action == Action::Trash)
            .unwrap()
            .rule;
        rule.id = "trash".into();
        Finding::from_trash_items(
            rule,
            vec![
                trash_item(1, Some(25)),
                trash_item(2, Some(25)),
                trash_item(3, None),
            ],
            true,
        )
    }

    #[test]
    fn each_way_a_scan_can_end_has_its_own_status() {
        use ScanStatus::*;
        // stopped, discovered, partly
        assert_eq!(scan_status(false, true, false), Complete);
        assert_eq!(scan_status(false, true, true), Partial);
        assert_eq!(scan_status(false, false, false), Failed);
        assert_eq!(scan_status(true, true, false), Cancelled);
        assert_eq!(scan_status(true, false, true), Cancelled);
    }

    #[test]
    fn an_unlisted_trash_stays_visible_but_never_reviews_for_deletion() {
        let bin = trash_fixture();
        let rule = bin.rule.clone();
        let live = LiveRules::from([(rule_key(&rule), &rule)]);
        let items = bin.trash_items().to_vec();
        // A genuinely empty bin has no row.
        assert!(trash_row(rule.clone(), Ok((vec![], (0, 0))), false).is_none());
        let listed = trash_row(rule.clone(), Ok((items.clone(), (50, 3))), false).unwrap();
        assert!(listed.trash_listed());
        assert_eq!(reviewed_trash(&listed, &live), Some(&items[..]));
        // A failed listing, or one whose count changed, is not an empty bin.
        for listing in [
            Err(io::ErrorKind::Other.into()),
            Ok((items[..2].to_vec(), (50, 3))),
        ] {
            let row = trash_row(rule.clone(), listing, false).unwrap();
            assert!(!row.trash_listed());
            assert_eq!((row.bytes, row.files), (0, 0));
            assert_eq!(reviewed_trash(&row, &live), None);
            assert!(
                !row.with_trash_items(vec![])
                    .trash_items()
                    .iter()
                    .any(|_| true)
            );
            // Listing it again makes a normal, live row.
            let relisted = row.with_trash_items(items.clone());
            assert!(relisted.trash_listed());
            assert_eq!(reviewed_trash(&relisted, &live), Some(&items[..]));
        }
        // Stopping the scan leaves no row.
        assert!(trash_row(rule, Err(io::ErrorKind::Interrupted.into()), true).is_none());
        // Reports never keep the bin.
        let report =
            crate::Core::storage::Report::new(&[Finding::unlisted_trash(bin.rule.clone())], None);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn trash_requires_a_matching_native_review_and_live_discovery() {
        let mut bin = trash_fixture();
        let rule = bin.rule.clone();
        let live = LiveRules::from([(rule_key(&rule), &rule)]);
        assert_eq!(reviewed_trash(&bin, &live), Some(bin.trash_items()));
        assert_eq!(reviewed_trash(&bin, &LiveRules::new()), None);
        bin.files += 1;
        assert_eq!(reviewed_trash(&bin, &live), None);
        bin.files -= 1;
        bin.bytes += 1;
        assert_eq!(reviewed_trash(&bin, &live), None);
        bin.bytes -= 1;
        let demo = Finding::demo(rule.clone(), 0, 0).with_trash_items(bin.trash_items().to_vec());
        assert_eq!(demo.trash_items(), bin.trash_items());
        assert_eq!(reviewed_trash(&demo, &live), None);
        let mut unidentified = trash_item(1, Some(25));
        unidentified.identity.clear();
        for invalid in [
            vec![],
            vec![unidentified],
            vec![trash_item(1, Some(25)), trash_item(1, Some(25))],
        ] {
            assert!(reviewed_trash(&bin.with_trash_items(invalid), &live).is_none());
        }
    }

    #[test]
    fn mixed_cleanup_passes_only_checked_identities_before_trashing_downloads() {
        let bin = trash_fixture();
        let live = LiveRules::from([(rule_key(&bin.rule), &bin.rule)]);
        let download = crate::Core::demo::findings()
            .into_iter()
            .find(|r| r.rule.action.is_download())
            .unwrap();
        let progress = Progress::default();
        let stop = AtomicBool::new(false);
        let selected = bin.with_trash_items(bin.trash_items()[1..].to_vec());
        assert_eq!((bin.bytes, bin.files), (50, 3));
        assert_eq!((selected.bytes, selected.files), (25, 2));
        let out = clean_selection(
            &[download.clone(), selected.clone()],
            &live,
            &stop,
            &progress,
            |items, _| {
                assert_eq!(items, &bin.trash_items()[1..]);
                assert_eq!(progress.snapshot().finished, 0);
                Ok(platform::TrashRemoval {
                    bytes: 25,
                    states: vec![platform::TrashStatus::Removed; 2],
                })
            },
            |row, out| {
                assert!(row.rule.action.is_download());
                assert_eq!(out.removed, 2);
                out.removed += row.files;
                out.trashed_files += row.files;
                out.trashed_bytes += row.bytes;
            },
        );
        assert_eq!((out.permanently_removed_files(), out.bytes), (2, 25));
        assert_eq!(
            (out.trashed_files, out.trashed_bytes),
            (download.files, download.bytes)
        );
        assert_eq!(out.skipped, 0);
        assert!(out.recovered.is_empty());
        let state = progress.snapshot();
        assert_eq!((state.finished, state.total, state.bytes), (3, 3, 25));
    }

    #[test]
    fn stale_and_partial_trash_removals_only_credit_verified_items_without_retrying() {
        let bin = trash_fixture();
        let live = LiveRules::from([(rule_key(&bin.rule), &bin.rule)]);
        let other = crate::Core::demo::findings()
            .into_iter()
            .find(|r| r.rule.action.is_download())
            .unwrap();
        use platform::TrashStatus::{Removed, Retained, Unverified};
        let partial = |bytes| {
            Ok(platform::TrashRemoval {
                bytes,
                states: vec![Retained, Removed, Unverified],
            })
        };
        for (result, bytes, count) in [
            (Err(io::ErrorKind::InvalidInput.into()), 0, 0),
            (Err(io::ErrorKind::Other.into()), 0, 0),
            (partial(25), 25, 1),
            (partial(0), 0, 1),
            (
                Ok(platform::TrashRemoval {
                    bytes: 100,
                    states: vec![Removed; 4],
                }),
                0,
                0,
            ),
        ] {
            let out = clean_selection(
                &[bin.clone(), other.clone(), bin.clone()],
                &live,
                &AtomicBool::new(false),
                &Progress::default(),
                |_, _| result,
                |_, out| {
                    out.trashed_files += 1;
                    out.removed += 1;
                },
            );
            assert_eq!(
                out.messages[0],
                format!("{} {}", t(UNKNOWN_TRASH.0), t(CHECK_TRASH))
            );
            assert_eq!(
                (out.skipped, out.bytes, out.removed, out.trashed_files),
                (6 - count, bytes, count + 1, 1)
            );
            assert!(out.recovered.is_empty());
            assert_eq!(out.skips.len() as u64, out.skipped);
            if count == 1 {
                assert_eq!(out.skips[0].reason, RETAINED_TRASH.0);
                assert_eq!(out.skips[1].reason, UNKNOWN_TRASH.0);
            }
        }
    }

    #[test]
    fn cancelled_cleanups_never_delete_trash_items() {
        let bin = trash_fixture();
        let live = LiveRules::from([(rule_key(&bin.rule), &bin.rule)]);
        let out = clean_selection(
            std::slice::from_ref(&bin),
            &live,
            &AtomicBool::new(true),
            &Progress::default(),
            |_, _| panic!("the bin must be left alone"),
            |_, _| panic!(),
        );
        assert_eq!((out.skipped, out.removed, out.bytes), (3, 0, 0));
        assert_eq!(out.skips.len(), 3);
        assert!(out.skips.iter().all(|item| item.reason == CANCELLED.0
            && item.advice == RETRY
            && item.name == "same-folder/same-name"));
    }

    #[test]
    fn found_names_in_the_cleanup_log_are_whole_and_never_translated() {
        // Interface text that English already shows differently.
        let key = "Scan my PC";
        let translated = t(key);
        assert_ne!(translated, key);
        let rule = |action, group: &str, label: &str| Rule {
            id: label.into(),
            running: false,
            label: label.into(),
            group: group.into(),
            detail: String::new(),
            action,
            path: PathBuf::from("games").join(label.replace('/', "-")),
            default_selected: false,
            min_age_days: 0,
            min_bytes: 0,
            reach: Default::default(),
        };
        let mut out = Outcome::default();
        for row in [
            rule(Action::Steam(70), "Steam games", "Fate/Stay Night"),
            rule(Action::Steam(71), "Steam games", key),
            rule(Action::Steam(72), "Steam games", "game\u{202e}txt.exe"),
            rule(Action::Cache, "Shader caches", key),
        ] {
            out.skip_cancelled(&Finding::demo(row, 1, 1));
        }
        let shown: Vec<_> = out
            .skips
            .iter()
            .map(|s| (s.title.as_str(), s.name.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Fate/Stay Night", "Fate/Stay Night"),
                (key, key),
                ("game\u{fffd}txt.exe", "game\u{fffd}txt.exe"),
                (translated.as_str(), translated.as_str()),
            ]
        );
        // A path is headed by its own name, with the full path beside it.
        out.skip(format!("/home/me/Downloads/{key}"), CANCELLED);
        let last = out.skips.last().unwrap();
        assert_eq!(last.title, key);
        assert_eq!(last.name, format!("/home/me/Downloads/{key}"));
        // A message names the item exactly as it was found.
        let stale = Finding {
            rule: rule(Action::Steam(71), "Steam games", key),
            bytes: 1,
            files: 1,
            review: Arc::new(Review::System),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut out = Outcome::default();
        clean_location(
            &stale,
            &HashMap::new(),
            false,
            &cancel,
            &mut out,
            None,
            false,
        );
        assert_eq!(
            out.messages,
            [t("{} is no longer eligible. Run a fresh scan.").replacen("{}", key, 1)]
        );
        assert_eq!(out.skips[0].title, key);
    }

    #[test]
    fn a_stop_during_the_trash_hand_over_reports_a_cancelled_cleanup() {
        let bin = trash_fixture();
        let live = LiveRules::from([(rule_key(&bin.rule), &bin.rule)]);
        let stop = AtomicBool::new(false);
        let out = clean_selection(
            std::slice::from_ref(&bin),
            &live,
            &stop,
            &Progress::default(),
            |_, flag| {
                // The cleanup's own stop request reaches the hand-over.
                assert!(std::ptr::eq(flag, &stop));
                stop.store(true, Ordering::Relaxed);
                Err(io::ErrorKind::Interrupted.into())
            },
            |_, _| panic!(),
        );
        assert_eq!((out.skipped, out.removed, out.bytes), (3, 0, 0));
        assert!(out.skips.iter().all(|item| item.reason == CANCELLED.0));
        assert!(out.messages.is_empty());
    }

    /// What a small file takes up on the drive.
    const BLOCK: u64 = 4096;

    pub(super) struct Fixture(pub(super) PathBuf);
    impl Fixture {
        pub(super) fn new() -> Self {
            static ID: AtomicU64 = AtomicU64::new(0);
            let path = crate::Core::tests_folder().join(format!(
                "spaceclarity-engine-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn rule(&self) -> Rule {
            Rule {
                id: "fixture".into(),
                running: false,
                label: "Cache".into(),
                group: "Temporary".into(),
                detail: String::new(),
                action: Action::Tree,
                path: self.0.clone(),
                default_selected: true,
                min_age_days: 0,
                min_bytes: 0,
                reach: Default::default(),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn installation_and_data_are_excluded_at_root_nested_and_single_file() {
        let fixture = Fixture::new();
        let install = fixture.0.join("program");
        let data = fixture.0.join("spaceclarity");
        for (folder, file) in [(&install, "spaceclarity"), (&data, "report.axn2")] {
            fs::create_dir_all(folder.join("sub")).unwrap();
            fs::write(folder.join("sub").join(file), b"protected").unwrap();
        }
        let other = fixture.0.join("other");
        fs::write(&other, b"ok").unwrap();
        let protected = ProtectedDirectories {
            installation: directory_identity(&install).unwrap(),
            data: directory_identity(&data).unwrap(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let scan = |rule, exclusions: &ProtectedDirectories| {
            inventory_outside_protected_directories(
                rule,
                &stop,
                &mut HashSet::new(),
                None,
                false,
                exclusions,
            )
        };
        let row = scan(fixture.rule(), &protected).unwrap();
        assert_eq!((row.files, row.bytes), (1, BLOCK));
        let Review::Files { dirs, .. } = row.review.as_ref() else {
            unreachable!()
        };
        assert!(dirs.is_empty());
        for (path, file) in [(install, "spaceclarity"), (data, "report.axn2")] {
            let mut rule = fixture.rule();
            rule.path = path.clone();
            assert!(scan(rule.clone(), &protected).is_none());
            rule.path = path.join("sub");
            assert!(scan(rule.clone(), &protected).is_none());
            rule.action = Action::Installer;
            rule.path = path.join("sub").join(file);
            assert!(scan(rule, &protected).is_none());
        }

        // A change to either protected identity invalidates the live file review.
        let live = protected_directories().unwrap();
        for changed in [
            ProtectedDirectories {
                installation: protected.installation,
                data: live.data.clone(),
            },
            ProtectedDirectories {
                installation: live.installation,
                data: protected.data,
            },
        ] {
            let row = scan(fixture.rule(), &changed).unwrap();
            let mut out = Outcome::default();
            clean_files(&row, &fixture.rule(), false, &stop, &mut out, None, false);
            assert_eq!((out.skipped, out.removed), (row.files, 0));
            assert!(other.exists());
        }
    }

    #[test]
    fn cleanup_leaves_empty_siblings_and_directories_emptied_by_others() {
        let fixture = Fixture::new();
        for dir in ["empty", "changed", "selected/inner"] {
            fs::create_dir_all(fixture.0.join(dir)).unwrap();
        }
        let other = fixture.0.join("changed/other");
        fs::write(&other, b"moved").unwrap();
        fs::write(fixture.0.join("selected/inner/old"), b"old").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let rule = fixture.rule();
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        fs::remove_file(other).unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (1, 1));
        assert!(fixture.0.join("empty").is_dir());
        assert!(fixture.0.join("changed").is_dir());
        assert!(!fixture.0.join("selected").exists());
    }

    #[test]
    fn rule_inventory_keeps_subfolders_recent_small_and_private_files() {
        let fixture = Fixture::new();
        let mut rule = fixture.rule();
        rule.group = catalog::CUSTOM.into();
        rule.label = "*.bak".into();
        rule.min_age_days = 7;
        rule.min_bytes = 2 << 20;
        rule.default_selected = false;
        fs::create_dir_all(rule.path.join("child")).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        for name in [
            "ok.bak",
            "small.bak",
            "child/old.bak",
            "Bookmarks.bak",
            "other.zip",
            "fresh.bak",
        ] {
            let length = if name == "small.bak" { 128 } else { 3 << 20 };
            let path = rule.path.join(name);
            fs::write(&path, vec![1; length]).unwrap();
            let f = fs::File::options().write(true).open(path).unwrap();
            if name != "fresh.bak" {
                let old = SystemTime::now() - Duration::from_secs(86400 * 9);
                f.set_modified(old).unwrap();
            }
        }
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!((row.files, row.bytes), (1, 3 << 20));
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert_eq!(out.removed, 1);
        assert!(!rule.path.join("ok.bak").exists());
        for name in [
            "small.bak",
            "child/old.bak",
            "Bookmarks.bak",
            "other.zip",
            "fresh.bak",
        ] {
            assert!(rule.path.join(name).exists());
        }
    }

    #[test]
    fn a_persons_own_files_stay_if_they_cannot_go_to_the_trash() {
        let fixture = Fixture::new();
        let mut rule = project(&fixture, "*.zip", "Downloads");
        rule.group = catalog::CUSTOM.into();
        rule.action = Action::OwnFiles;
        let stop = Arc::new(AtomicBool::new(false));
        aged(&rule.path.join("old.zip"), 9);
        aged(&rule.path.join("new.zip"), 1);
        aged(&rule.path.join("old.iso"), 9);
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.files, 1);
        let Review::Files { entries, .. } = row.review.as_ref() else {
            unreachable!()
        };
        // Whatever is set in Settings, nothing deletes them for good.
        let location = remove::Location {
            rule: &rule,
            cancel: &stop,
            include_readonly_caches: false,
        };
        assert_eq!(remove::files(&location, entries, None), [Err(GUARD)]);
        assert!(rule.path.join("old.zip").exists());
        let moved = trashing::download(&rule, &entries[0], &stop, || Ok(()), |_| false);
        assert_eq!(moved.unwrap(), Destination::Trashed);
        rule.path = fixture.0.join("Other");
        assert!(trashing::download(&rule, &entries[0], &stop, || Ok(()), |_| false).is_err());
    }

    /// A file that nobody has touched for this many days.
    fn aged(path: &Path, days: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, [1; 50]).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        let old = SystemTime::now() - Duration::from_secs(days * 86400);
        file.set_modified(old).unwrap();
    }

    fn project(fixture: &Fixture, label: &str, path: &str) -> Rule {
        let mut rule = fixture.rule();
        rule.group = catalog::PROJECTS.into();
        rule.label = label.into();
        rule.min_age_days = 7;
        rule.default_selected = false;
        rule.path = fixture.0.join(path);
        rule
    }

    #[test]
    fn a_build_goes_as_a_whole_and_only_once_nothing_in_it_is_new() {
        let fixture = Fixture::new();
        let rule = project(&fixture, "Rust — Example", "debug");
        let stop = Arc::new(AtomicBool::new(false));
        let mark = rule.path.join(".fingerprint/ssl-0123456789abcdef/lib-ssl");
        let library = rule.path.join("build/ssl-0123456789abcdef/out/libssl.a");
        let part = rule.path.join("deps/libssl-0123456789abcdef.rlib");
        let program = rule.path.join("example");
        for file in [&library, &part, &mark, &program] {
            aged(file, 9);
        }
        let look = || inventory(rule.clone(), &stop, &mut HashSet::new(), None, true);
        // Built again yesterday, but only in part.
        let fresh = rule.path.join("deps/libapp-0123456789abcdef.rlib");
        aged(&fresh, 1);
        assert!(look().is_none());
        aged(&fresh, 8);
        let row = look().unwrap();
        assert_eq!((row.files, row.bytes), (4, 4 * BLOCK));
        // Cargo would link a library that is gone if it kept its mark. When
        // the mark changed since the scan, nothing goes.
        aged(&mark, 8);
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.skipped), (0, 4));
        assert!(library.exists() && part.exists() && mark.exists());
        let row = look().unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.bytes, out.skipped), (4, 4 * BLOCK, 0));
        // The finished program stays, and so does the folder.
        assert_eq!(fs::read_dir(&rule.path).unwrap().count(), 1);
        assert!(program.is_file());
    }

    #[test]
    fn installed_packages_are_offered_only_if_all_of_them_can_go() {
        let fixture = Fixture::new();
        let rule = project(&fixture, "Node.js — Site", "node_modules");
        let stop = Arc::new(AtomicBool::new(false));
        let files = [
            ".bin/demo",
            ".package-lock.json",
            "demo/index.js",
            "demo/package.json",
            "history/lib/.eslintrc",
            "history/package.json",
        ];
        for file in files {
            aged(&rule.path.join(file), 9);
        }
        let look = || inventory(rule.clone(), &stop, &mut HashSet::new(), None, true);
        // A second name for a file, as pnpm and Bun make them.
        let shared = rule.path.join("demo/shared.js");
        aged(&fixture.0.join("store.js"), 9);
        fs::hard_link(fixture.0.join("store.js"), &shared).unwrap();
        let with_shared = look().unwrap();
        // That file stays in the store, so it frees nothing.
        assert_eq!((with_shared.files, with_shared.bytes), (7, 6 * BLOCK));
        fs::remove_file(&shared).unwrap();
        let mut permissions = fs::metadata(rule.path.join("demo/index.js"))
            .unwrap()
            .permissions();
        let writable = permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(rule.path.join("demo/index.js"), permissions).unwrap();
        assert!(look().is_none());
        fs::set_permissions(rule.path.join("demo/index.js"), writable).unwrap();
        let row = look().unwrap();
        assert_eq!(row.files, 6);
        let Review::Files { entries, .. } = row.review.as_ref() else {
            unreachable!()
        };
        let first: Vec<_> = entries[..3]
            .iter()
            .map(|e| e.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert!(
            first
                .iter()
                .all(|n| matches!(*n, "package.json" | ".package-lock.json"))
        );
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.skipped), (6, 0));
        assert_eq!(fs::read_dir(&rule.path).unwrap().count(), 0);
    }

    #[test]
    fn a_model_goes_with_its_list_and_what_others_need_stays() {
        let fixture = Fixture::new();
        let stop = Arc::new(AtomicBool::new(false));
        let store = fixture.0.join("models");
        let file = |name: &str| store.join(name);
        let weights = file("blobs/sha256-a");
        let list = file("manifests/registry.ollama.ai/library/phi/4");
        let shared = file("blobs/sha256-b");
        for file in [&weights, &list, &shared] {
            aged(file, 1);
        }
        let mut rule = project(&fixture, "Ollama — phi:4", "models");
        rule.group = catalog::MODELS.into();
        rule.min_age_days = 0;
        rule.reach.files = vec![weights.clone(), list.clone()];
        let look = || inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let row = look();
        assert_eq!(row.files, 2);
        // The weights are in use, or not what they were. The list stays too,
        // so Ollama still has the whole model.
        aged(&weights, 2);
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (0, 2));
        assert!(weights.exists() && list.exists());
        // Another model needs one of the files since the scan.
        let row = look();
        let mut live = rule.clone();
        live.reach.files.truncate(1);
        let mut out = Outcome::default();
        clean_files(&row, &live, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (1, 1));
        aged(&weights, 1);
        let mut out = Outcome::default();
        clean_files(&look(), &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (2, 0));
        assert!(shared.exists() && !store.join("manifests/registry.ollama.ai").exists());
    }

    #[test]
    fn the_caches_of_a_python_project_go_and_its_folders_stay() {
        let fixture = Fixture::new();
        let rule = project(&fixture, "Python — Charts", "Charts");
        let stop = Arc::new(AtomicBool::new(false));
        for file in [
            "main.py",
            "pkg/__pycache__/chart.cpython-315.pyc",
            "old/__pycache__/gone.cpython-314.pyc",
            "pkg/data.pyc",
            "venv/Lib/__pycache__/site.cpython-315.pyc",
        ] {
            aged(&rule.path.join(file), 9);
        }
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.files, 2);
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (2, 0));
        for kept in ["main.py", "pkg/data.pyc", "old", "venv/Lib/__pycache__"] {
            assert!(rule.path.join(kept).exists(), "{kept}");
        }
        assert!(!rule.path.join("old/__pycache__").exists());
    }

    #[test]
    fn reviewed_files_only_and_live_comparison() {
        let fixture = Fixture::new();
        let rule = fixture.rule();
        let stop = Arc::new(AtomicBool::new(false));
        let keep = fixture.0.join("changed");
        let approved = fixture.0.join("approved");
        fs::write(&keep, b"before").unwrap();
        fs::write(&approved, b"clear").unwrap();
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.files, 2);
        fs::write(&keep, b"edited later").unwrap();
        let fresh = fixture.0.join("new");
        fs::write(&fresh, b"never reviewed").unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert!(keep.is_file() && fresh.is_file() && !approved.exists());
        assert_eq!((out.removed, out.bytes, out.skipped), (1, BLOCK, 1));
        assert!(fixture.0.is_dir());
    }
    #[test]
    fn a_link_goes_without_what_it_leads_to() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        let source = outside.0.join("source");
        fs::write(&source, b"outside").unwrap();
        let root = &fixture.0;
        fs::hard_link(&source, root.join("other-name")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("broken")).unwrap();
        std::os::unix::fs::symlink(&outside.0, root.join("link")).unwrap();
        fs::write(root.join("ok"), b"A").unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let mut rule = fixture.rule();
        rule.min_age_days = 1;
        assert!(inventory(rule.clone(), &flag, &mut HashSet::new(), None, false).is_none());
        rule.min_age_days = 0;
        let row = inventory(rule.clone(), &flag, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.files, 4);
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &flag, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (4, 0));
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        assert_eq!(fs::read(source).unwrap(), b"outside");
    }
    #[test]
    fn only_what_a_cleanup_frees_counts_whatever_length_a_file_has() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        let shared = outside.0.join("hardlinked");
        fs::write(&shared, vec![1u8; 65536]).unwrap();
        fs::hard_link(&shared, fixture.0.join("alias")).unwrap();
        let path = fixture.0.join("measured");
        fs::write(&path, vec![7u8; 8192]).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(128 << 20)
            .unwrap();
        let row = inventory(
            fixture.rule(),
            &AtomicBool::new(false),
            &mut HashSet::new(),
            None,
            false,
        )
        .unwrap();
        assert_eq!(row.files, 2);
        use std::os::unix::fs::MetadataExt;
        let on_drive = fs::metadata(&path).unwrap().blocks() * 512;
        assert!(on_drive < 1 << 20);
        assert_eq!(row.allocated_bytes(), Some(on_drive));
    }

    #[test]
    fn new_identity_same_name_and_size_is_skipped() {
        let fixture = Fixture::new();
        let rule = fixture.rule();
        let file = fixture.0.join("replace");
        fs::write(&file, b"abc").unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &flag, &mut HashSet::new(), None, false).unwrap();
        fs::rename(&file, fixture.0.join("original")).unwrap();
        fs::write(&file, b"xyz").unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &flag, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(out.skips.len(), 1);
        assert_eq!(out.skips[0].name, file.to_string_lossy());
        assert_eq!(out.skips[0].reason, CHANGED.0);
        assert_eq!(out.skips[0].advice, RECHECK);
        assert_eq!(fs::read(&file).unwrap(), b"xyz");
    }
    #[test]
    fn trees_never_remove_unreviewed_contents_or_runtime_directory() {
        let fixture = Fixture::new();
        let sub = fixture.0.join("sub");
        let runtime = fixture.0.join(".net");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        fs::write(sub.join("old"), b"visible").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let rule = fixture.rule();
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        fs::write(sub.join("appeared"), b"new").unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert!(sub.join("appeared").is_file() && runtime.is_dir() && !sub.join("old").exists());
        assert_eq!(out.removed, 1);
    }
    #[test]
    fn cancellation_leaves_reviewed_files_in_place() {
        let fixture = Fixture::new();
        let rule = fixture.rule();
        let path = fixture.0.join("reviewed");
        fs::write(&path, b"keep").unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &flag, &mut HashSet::new(), None, false).unwrap();
        flag.store(true, Ordering::Relaxed);
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &flag, &mut out, None, false);
        assert!(path.exists());
        assert_eq!((out.removed, out.skipped), (0, 1));
    }
    #[test]
    fn launcher_web_caches_remove_only_reviewed_contents_inside_the_selected_root() {
        let fixture = Fixture::new();
        let cancel = Arc::new(AtomicBool::new(false));
        for relative in ["Steam/htmlcache", "EpicGamesLauncher/Saved/webcache_4147"] {
            let root = fixture.0.join(relative);
            let reviewed = [
                "index",
                "data_0",
                "f_ABc123",
                "Cookies",
                "Default/Network/Cookies",
                "Default/Sessions/Session_123",
                "Default/Cache/Cache_Data/data_4",
                "unrecognized/nested/other.bin",
            ];
            for name in reviewed {
                let path = root.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, b"x").unwrap();
            }
            let neighbour = root.parent().unwrap().join("SavedGames/game.dat");
            fs::create_dir_all(neighbour.parent().unwrap()).unwrap();
            fs::write(&neighbour, b"save").unwrap();
            let mut rule = fixture.rule();
            rule.action = Action::LauncherProfile;
            rule.default_selected = false;
            rule.path = root.clone();
            let row = inventory(rule.clone(), &cancel, &mut HashSet::new(), None, false).unwrap();
            let count = reviewed.len() as u64;
            assert_eq!((row.files, row.bytes), (count, count * BLOCK));

            let arrivals = ["f_123456", "Default/Sessions/Session_456"];
            for name in arrivals {
                fs::write(root.join(name), b"new").unwrap();
            }
            let mut out = Outcome::default();
            clean_files(&row, &rule, true, &cancel, &mut out, None, false);
            assert_eq!((out.removed, out.trashed_files, out.skipped), (count, 0, 0));
            for name in reviewed {
                assert!(!root.join(name).exists(), "{name}");
            }
            assert!(!root.join("unrecognized").exists());
            for name in arrivals {
                assert_eq!(fs::read(root.join(name)).unwrap(), b"new");
            }
            assert_eq!(fs::read(neighbour).unwrap(), b"save");
        }
    }

    #[test]
    fn directory_stack_visits_siblings_and_removes_empty_children_first() {
        let fixture = Fixture::new();
        let mut rule = fixture.rule();
        rule.group = "Renamed category".into();
        rule.action = Action::Tree;
        for dir in ["one/deep/nested", "two/another", "three"] {
            let path = fixture.0.join(dir);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("old"), b"123").unwrap();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let size = managed_size(&fixture.0, &cancel, None);
        assert_eq!(size, Some((3 * BLOCK, 3)));
        let row = inventory(rule.clone(), &cancel, &mut HashSet::new(), None, false).unwrap();
        assert_eq!((row.files, row.bytes), (3, 3 * BLOCK));
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &cancel, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (3, 0));
        assert!(fixture.0.is_dir() && fs::read_dir(&fixture.0).unwrap().next().is_none());
    }

    fn backdate(path: &Path) {
        let handle = fs::File::open(path).unwrap();
        handle
            .set_modified(SystemTime::now() - Duration::from_secs(91 * 86_400))
            .unwrap();
    }

    fn leftover_fixture(fixture: &Fixture) -> Rule {
        let path = fixture.0.join(".config/OldEditor");
        let child = path.join("history");
        fs::create_dir_all(&child).unwrap();
        let data = child.join("data");
        fs::write(&data, vec![1; 50 << 20]).unwrap();
        let settings = path.join("settings");
        fs::write(&settings, b"old").unwrap();
        for p in [&data, &settings, &child, &path] {
            backdate(p);
        }
        Rule {
            id: format!("Leftover app folders/{}", path.to_string_lossy()),
            group: "Leftover app folders".into(),
            running: false,
            label: "OldEditor".into(),
            action: Action::Leftover,
            path,
            detail: String::new(),
            min_age_days: 90,
            min_bytes: 50 << 20,
            reach: Default::default(),
            default_selected: false,
        }
    }

    #[test]
    fn one_recent_file_among_many_rules_out_a_leftover_on_any_number_of_threads() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let part = |i: usize| rule.path.join(format!("part {}", i % 11));
        for i in 0..300 {
            let folder = part(i).join(i.to_string());
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join("data");
            fs::write(&file, b"old").unwrap();
            backdate(&file);
            backdate(&folder);
        }
        (0..11).for_each(|i| backdate(&part(i)));
        backdate(&rule.path);
        let stop = AtomicBool::new(false);
        let scan = |threads| {
            with_threads(threads, || {
                inventory(rule.clone(), &stop, &mut HashSet::new(), None, false)
            })
        };
        for threads in [1, 8] {
            assert_eq!(scan(threads).unwrap().files, 302);
        }
        fs::write(part(70).join("70/data"), b"new").unwrap();
        for threads in [1, 8] {
            assert!(scan(threads).is_none());
        }
    }

    /// The files below a folder, by their names inside it.
    fn listed(root: &Path) -> std::collections::BTreeSet<String> {
        let mut names = std::collections::BTreeSet::new();
        let mut folders = vec![root.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                names.insert(name.into_owned());
                if path.is_dir() {
                    folders.push(path);
                }
            }
        }
        names
    }

    /// 400 files in folders inside folders, reviewed.
    fn reviewed(stop: &AtomicBool) -> (Fixture, Finding) {
        let fixture = Fixture::new();
        for i in 0..400 {
            let folder = fixture.0.join(format!("{}/{}", i % 5, i % 40));
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("file {i}")), vec![1; i + 1]).unwrap();
        }
        let row = inventory(fixture.rule(), stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.files, 400);
        (fixture, row)
    }

    fn no_questions(_: &str) -> bool {
        panic!("nothing here is trashed")
    }

    #[test]
    fn files_removed_on_several_threads_leave_the_same_folders_and_receipt() {
        let clean = |threads| {
            let stop = Arc::new(AtomicBool::new(false));
            let (fixture, row) = reviewed(&stop);
            // One file changes, and one arrives, after the review.
            fs::write(fixture.0.join("2/7/file 87"), b"changed").unwrap();
            fs::write(fixture.0.join("4/9/arrived"), b"new").unwrap();
            let progress = Progress::default();
            progress.prepare([("Temporary", 400)]);
            let ui = CleanupFeedback {
                progress: &progress,
                confirm: no_questions,
            };
            let mut out = Outcome::default();
            with_threads(threads, || {
                let rule = fixture.rule();
                clean_files(&row, &rule, false, &stop, &mut out, Some(ui), false);
            });
            assert_eq!(progress.snapshot().finished, 400);
            let skips: Vec<_> = out.skips.iter().map(|skip| skip.title.clone()).collect();
            (out.removed, out.bytes, skips, listed(&fixture.0))
        };
        let one = clean(1);
        assert_eq!((one.0, one.1), (399, 399 * BLOCK));
        assert_eq!(one.2, ["file 87"]);
        assert_eq!(
            one.3.iter().map(String::as_str).collect::<Vec<_>>(),
            ["2", "2/7", "2/7/file 87", "4", "4/9", "4/9/arrived"]
        );
        for threads in [2, 9] {
            assert_eq!(clean(threads), one);
        }
    }

    #[test]
    fn a_stop_during_removal_accounts_for_every_file() {
        for threads in [1, 6] {
            let stop = Arc::new(AtomicBool::new(false));
            let (fixture, row) = reviewed(&stop);
            let progress = Progress::default();
            progress.prepare([("Temporary", 400)]);
            let ui = CleanupFeedback {
                progress: &progress,
                confirm: no_questions,
            };
            let mut out = Outcome::default();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while progress.snapshot().finished < 40 {
                        std::thread::yield_now();
                    }
                    stop.store(true, Ordering::Relaxed);
                });
                with_threads(threads, || {
                    let rule = fixture.rule();
                    clean_files(&row, &rule, false, &stop, &mut out, Some(ui), false);
                });
            });
            // The stop may come too late on a fast drive. Either way, each
            // file is gone and counted, or still here and listed.
            assert_eq!(out.removed + out.skipped, 400);
            let left = listed(&fixture.0);
            let files = left.iter().filter(|name| name.contains("file")).count();
            assert_eq!(files as u64, out.skipped);
            assert_eq!(out.skips.len() as u64, out.skipped);
            assert!(out.skips.iter().all(|skip| skip.reason == CANCELLED.0));
        }
    }

    #[test]
    fn leftover_rejects_partial_old_tree_and_never_enables_readonly_override() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let stop = Arc::new(AtomicBool::new(false));
        let scan = || inventory(rule.clone(), &stop, &mut HashSet::new(), None, true);
        assert_eq!(scan().unwrap().files, 2);
        let file = rule.path.join("settings");
        fs::write(&file, b"recent").unwrap();
        assert!(scan().is_none());
        backdate(&file);
        let permissions = file.metadata().unwrap().permissions();
        let mut protected = permissions.clone();
        protected.set_readonly(true);
        fs::set_permissions(&file, protected).unwrap();
        let progress = Progress::default();
        assert!(
            inventory(
                rule.clone(),
                &stop,
                &mut HashSet::new(),
                Some(&progress),
                true
            )
            .is_none()
        );
        assert!(progress.snapshot().readonly_leftovers);
        fs::set_permissions(&file, permissions).unwrap();
        // What has another name somewhere else stays on the drive.
        fs::hard_link(&file, fixture.0.join("alias")).unwrap();
        let row = scan().unwrap();
        assert_eq!((row.files, row.bytes), (2, 50 << 20));
    }

    #[test]
    fn unverified_folder_uses_a_live_review_and_cannot_be_removed_if_it_becomes_installed() {
        let fixture = Fixture::new();
        let mut rule = leftover_fixture(&fixture);
        rule.group = "Unverified app folders".into();
        rule.id = format!("{}/{}", rule.group, rule.path.to_string_lossy());
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let mut out = Outcome::default();
        // Fresh discovery excludes a folder once it matches an installed application.
        clean_location(&row, &LiveRules::new(), false, &stop, &mut out, None, false);
        assert_eq!(out.removed, 0);
        assert!(rule.path.exists());
        let rules = LiveRules::from([(rule_key(&rule), &rule)]);
        let mut out = Outcome::default();
        clean_location(&row, &rules, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (2, 0));
        assert!(!rule.path.exists());
    }

    #[test]
    fn leftover_requires_live_complete_match_and_prunes_only_its_own_empty_root() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let stop = Arc::new(AtomicBool::new(false));
        let scan = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false);
        let row = scan.unwrap();
        assert_eq!((row.files, row.bytes), (2, (50 << 20) + BLOCK));
        let mut partial = rule.clone();
        partial.action = Action::InspectOnly;
        assert!(inventory(partial.clone(), &stop, &mut HashSet::new(), None, false).is_none());
        let mut selected = rule.clone();
        selected.default_selected = true;
        for live in [
            LiveRules::new(),
            LiveRules::from([(rule_key(&partial), &partial)]),
            LiveRules::from([(rule_key(&selected), &selected)]),
        ] {
            let mut out = Outcome::default();
            clean_location(&row, &live, false, &stop, &mut out, None, false);
            assert_eq!((out.skipped, out.removed), (2, 0));
            assert!(rule.path.join("history/data").is_file());
            assert!(rule.path.join("settings").is_file());
        }

        let live = LiveRules::from([(rule_key(&rule), &rule)]);
        let mut out = Outcome::default();
        clean_location(&row, &live, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.bytes, out.skipped), (2, row.bytes, 0));
        assert!(!rule.path.exists());
        assert!(rule.path.parent().unwrap().is_dir());
    }

    #[test]
    fn leftover_after_discovery_keeps_changed_and_unreviewed_files() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let live = LiveRules::from([(rule_key(&rule), &rule)]);
        // Simulate changes after final discovery, while another row is running.
        let edited = rule.path.join("settings");
        let added = rule.path.join("history/new");
        fs::write(&edited, b"edited after review").unwrap();
        fs::write(&added, b"another file").unwrap();
        let mut out = Outcome::default();
        clean_location(&row, &live, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.bytes, out.skipped), (1, 50 << 20, 1));
        assert!(!rule.path.join("history/data").exists());
        assert_eq!(fs::read(edited).unwrap(), b"edited after review");
        assert_eq!(fs::read(added).unwrap(), b"another file");
    }

    #[test]
    fn trash_leftover_hands_off_one_intact_directory_including_empty_children() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let empty = rule.path.join("empty");
        fs::create_dir(&empty).unwrap();
        backdate(&empty);
        backdate(&rule.path);
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let destination = fixture.0.join("simulated-bin");
        let result = trashing::folder(
            &row,
            &stop,
            |path, handle, verify| {
                assert_eq!(path, rule.path);
                assert!(handle.stamp().directory);
                assert!(verify());
                fs::rename(path, &destination)
            },
            |_| panic!("no confirmation on successful trash"),
        );
        assert_eq!(result.unwrap(), Destination::Trashed);
        assert!(!rule.path.exists());
        assert!(destination.join("empty").is_dir());
        assert!(destination.join("history/data").is_file());
        assert_eq!(fs::read(destination.join("settings")).unwrap(), b"old");
    }

    #[test]
    fn leftover_rechecks_children_at_the_move_and_after_consent() {
        for during_prompt in [false, true] {
            let fixture = Fixture::new();
            let rule = leftover_fixture(&fixture);
            let stop = Arc::new(AtomicBool::new(false));
            let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
            let arrival = rule.path.join("history/new");
            let add = || {
                fs::write(&arrival, b"arrived after review").unwrap();
                backdate(&arrival);
            };
            let result = trashing::folder(
                &row,
                &stop,
                |_, _, verify| {
                    assert!(verify());
                    if during_prompt {
                        return Err(platform::no_trash_error());
                    }
                    add();
                    assert!(!verify());
                    Err(changed())
                },
                |_| {
                    assert!(during_prompt);
                    add();
                    true
                },
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert!(arrival.is_file() && rule.path.join("history/data").is_file());
            assert_eq!(fs::read(rule.path.join("settings")).unwrap(), b"old");
            // A freshly discovered path alone cannot authorise a stale review.
            assert!(trashing::folder(&row, &stop, |_, _, _| panic!(), |_| panic!()).is_err());
        }
    }

    #[test]
    fn the_move_of_a_folder_observes_a_cancellation() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let result = trashing::folder(
            &row,
            &stop,
            |_, _, verify| {
                assert!(verify());
                stop.store(true, Ordering::Release);
                assert!(!verify());
                Err(platform::no_trash_error())
            },
            |_| panic!("a cancellation must suppress the prompt"),
        );
        assert!(result.is_err());
        assert!(rule.path.join("history/data").is_file());
    }

    #[test]
    fn a_folder_without_a_trash_requires_fresh_consent_and_matching_contents() {
        let fixture = Fixture::new();
        let rule = leftover_fixture(&fixture);
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        for accept in [false, true] {
            let result = trashing::folder(
                &row,
                &stop,
                |_, _, verify| {
                    assert!(verify());
                    Err(platform::no_trash_error())
                },
                |_| accept,
            );
            if accept {
                assert_eq!(result.unwrap(), Destination::ConfirmedPermanent);
            } else {
                assert!(platform::has_no_trash(&result.unwrap_err()));
            }
            // Even consent never leads to a deletion here.
            assert!(rule.path.join("history/data").is_file());
            assert_eq!(fs::read(rule.path.join("settings")).unwrap(), b"old");
        }
    }

    #[test]
    fn a_download_is_permanent_only_after_consent_and_fresh_verification() {
        let fixture = Fixture::new();
        let stop = Arc::new(AtomicBool::new(false));
        let mut rule = fixture.rule();
        rule.action = Action::Installer;
        rule.path = fixture.0.join("old.deb");
        rule.default_selected = false;
        fs::write(&rule.path, b"old").unwrap();
        let scan = || Entry {
            path: rule.path.clone(),
            stamp: look(&rule.path).unwrap(),
        };
        let entry = scan();
        let too_big = || Err(platform::no_trash_error());
        assert!(
            trashing::download(
                &rule,
                &entry,
                &stop,
                || Err(io::ErrorKind::PermissionDenied.into()),
                |_| panic!()
            )
            .is_err()
        );
        assert!(trashing::download(&rule, &entry, &stop, too_big, |_| false).is_err());
        assert!(
            trashing::download(&rule, &entry, &stop, too_big, |_| {
                stop.store(true, Ordering::Release);
                true
            })
            .is_err()
        );
        assert_eq!(fs::read(&rule.path).unwrap(), b"old");
        stop.store(false, Ordering::Release);
        assert!(
            trashing::download(&rule, &entry, &stop, too_big, |_| {
                fs::write(&rule.path, b"changed during prompt").unwrap();
                true
            })
            .is_err()
        );
        assert_eq!(fs::read(&rule.path).unwrap(), b"changed during prompt");
        assert_eq!(
            trashing::download(&rule, &scan(), &stop, too_big, |_| true).unwrap(),
            Destination::ConfirmedPermanent
        );
        assert!(!rule.path.exists());
    }

    #[test]
    fn inspection_only_or_retagged_findings_cannot_authorise_cleanup() {
        let fixture = Fixture::new();
        let file = fixture.0.join("preferences");
        fs::write(&file, b"keep").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut row = inventory(fixture.rule(), &stop, &mut HashSet::new(), None, false).unwrap();
        for action in [Action::Leftover, Action::InspectOnly, Action::System] {
            row.rule.action = action;
            let rule = row.rule.clone();
            assert!(inventory(rule.clone(), &stop, &mut HashSet::new(), None, true).is_none());
            let rules = LiveRules::from([(rule_key(&rule), &rule)]);
            for trash in [true, false] {
                let mut out = Outcome::default();
                clean_location(&row, &rules, trash, &stop, &mut out, None, true);
                assert_eq!((out.removed, out.trashed_files, out.skipped), (0, 0, 1));
                let Review::Files { entries, .. } = row.review.as_ref() else {
                    unreachable!()
                };
                assert!(inspect_live(&rule, &entries[0], trash, true).is_err());
                assert_eq!(fs::read(&file).unwrap(), b"keep");
            }
        }
    }

    #[test]
    fn rediscovery_index_requires_id_path_and_typed_action() {
        let fixture = Fixture::new();
        let rule = fixture.rule();
        let live = LiveRules::from([(rule_key(&rule), &rule)]);
        let mut changed = rule.clone();
        assert!(live.contains_key(&rule_key(&changed)));
        changed.action = Action::Leftover;
        assert!(!live.contains_key(&rule_key(&changed)));
        changed = rule.clone();
        changed.path.push("new");
        assert!(!live.contains_key(&rule_key(&changed)));
        changed = rule.clone();
        changed.id.push('x');
        assert!(!live.contains_key(&rule_key(&changed)));
    }

    #[test]
    fn read_only_items_are_excluded_and_protected_if_changed_after_review() {
        let fixture = Fixture::new();
        let rule = fixture.rule();
        let path = fixture.0.join("protected");
        fs::write(&path, b"keep").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut protected = original.clone();
        protected.set_readonly(true);
        fs::set_permissions(&path, protected).unwrap();
        assert!(inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).is_none());
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        fs::set_permissions(path, original).unwrap();
    }

    #[test]
    fn readonly_override_requires_a_typed_regenerable_cache_and_two_opt_ins() {
        let fixture = Fixture::new();
        let path = fixture.0.join("f_deadbe");
        fs::write(&path, b"cache").unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut rule = fixture.rule();
        rule.group = "Applications".into();
        let scan = |rule: &Rule, enabled| {
            inventory(rule.clone(), &stop, &mut HashSet::new(), None, enabled)
        };
        for action in [
            Action::Tree,
            Action::System,
            Action::Leftover,
            Action::Installer,
            Action::LargeDownload,
            Action::InspectOnly,
        ] {
            rule.action = action;
            rule.path = if action.directory() {
                fixture.0.clone()
            } else {
                path.clone()
            };
            assert!(scan(&rule, true).is_none(), "{action:?}");
        }
        rule.path = fixture.0.clone();
        rule.action = Action::Cache;
        assert!(scan(&rule, false).is_none());
        let finding = scan(&rule, true).unwrap();
        assert_eq!((finding.readonly_files(), finding.files), (1, 1));
        let mut out = Outcome::default();
        clean_files(&finding, &rule, false, &stop, &mut out, None, false);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        // A changed right to write cannot be approved by enabling the setting.
        fs::set_permissions(&path, original.clone()).unwrap();
        let mut out = Outcome::default();
        clean_files(&finding, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(fs::read(&path).unwrap(), b"cache");
        let mut readonly = original;
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let reviewed = scan(&rule, true).unwrap();
        let mut out = Outcome::default();
        clean_files(&reviewed, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.skipped), (1, 0));
        assert!(!path.exists());
    }

    #[test]
    fn enabling_the_override_does_not_expand_an_earlier_review() {
        let fixture = Fixture::new();
        let mut rule = fixture.rule();
        rule.action = Action::Cache;
        let path = fixture.0.join("mutable");
        fs::write(&path, b"cache").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let row = inventory(rule.clone(), &stop, &mut HashSet::new(), None, false).unwrap();
        assert_eq!(row.readonly_files(), 0);
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let mut out = Outcome::default();
        clean_files(&row, &rule, false, &stop, &mut out, None, true);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(fs::read(&path).unwrap(), b"cache");
        fs::set_permissions(path, original).unwrap();
    }
}
