//! Worker threads own the live review data. Only small progress snapshots cross
//! into Slint while a job is in flight. Joining returns the authoritative result.
use super::{
    MainWindow, ProgressData, ProgressRow,
    map::{IndexedMap, choice::Source},
};
use crate::{
    Controls::{
        spinner::{Drawing, turn},
        symbol,
    },
    Core::{
        catalog::{Action, CUSTOM, DEVELOPERS, MODELS, OLD, PROJECTS, SYSTEM},
        engine::{
            self, Change, Finding, Outcome, Repacked,
            chosen::{self, Item},
            compact::{self, Changed, Place},
            duplicates::{self, Choice, Merged},
            progress::{Group, Progress, ScanPace, Status},
        },
        format_bytes,
        localise::t,
        number,
        platform::compression::Method,
        storage::{self, Report},
    },
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

pub(super) struct ScanResult {
    pub items: Vec<Finding>,
    pub report: Report,
    pub saved: Option<std::io::Result<PathBuf>>,
    /// Places that have nothing to clean, or aren't there any more.
    pub empty: Vec<PathBuf>,
    /// A folder from Settings couldn't be searched.
    pub gaps: bool,
}

impl ScanResult {
    pub(super) fn demo(items: Vec<Finding>) -> Self {
        Self {
            report: Report::new(&items, None),
            items,
            saved: None,
            empty: vec![],
            gaps: false,
        }
    }
}

pub(super) enum Work {
    Scanned(Box<ScanResult>),
    Failed(&'static str),
    Cleaned(Outcome),
    /// The duplicate copies that are no longer where they were.
    Trashed(Outcome, HashSet<PathBuf>),
    /// The duplicate copies that are only other names now.
    Merged(Merged),
    /// What is left of the map after some of it went to the Trash.
    Discarded(Outcome, Option<Box<IndexedMap>>),
    /// What became of each folder's files with this method. Without one they
    /// are stored as before.
    Repacked(Outcome, Vec<Changed>, Option<Method>),
    Cancelled,
}

/// What a job is about. The numbers are those of `ProgressData.task`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Scan = -1,
    Clean = 0,
    Compress = 1,
    Decompress = 2,
    Link = 3,
}

impl Task {
    fn cleaning(self) -> bool {
        self != Self::Scan
    }

    fn drawing(self) -> Drawing {
        match self {
            Self::Scan => Drawing::Scan,
            Self::Clean | Self::Link => Drawing::Clean,
            Self::Compress | Self::Decompress => Drawing::Pack,
        }
    }
}

pub(super) struct Job {
    task: Task,
    started: Instant,
    progress: Arc<Progress>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Work>>,
    spawn_error: Option<String>,
}

fn scan_error(state: &Status) -> Option<&'static str> {
    state.error.or_else(|| {
        (!state.ready || state.active.is_some() || state.finished != state.total)
            .then_some("The scan did not finish. Scan again.")
    })
}

const NO_LOCATIONS: &str = "Could not find the cleanup locations. Scan again.";

// Publish only completed cleanup findings. A write failure still leaves the review available.
fn finish_scan(
    scan: engine::Scan,
    cancel: &AtomicBool,
    tracker: &Progress,
    save: impl FnOnce(&Report) -> std::io::Result<PathBuf>,
) -> Work {
    let engine::Scan {
        findings: items,
        status,
        empty,
        gaps,
    } = scan;
    if cancel.load(Ordering::Acquire) || status == engine::ScanStatus::Cancelled {
        return Work::Cancelled;
    }
    let state = tracker.snapshot();
    if let Some(error) = scan_error(&state) {
        return Work::Failed(error);
    }
    // A report would imply that the missing folders had no contents.
    if status != engine::ScanStatus::Complete {
        return Work::Failed(NO_LOCATIONS);
    }
    if !tracker.begin_save(cancel) {
        return Work::Cancelled;
    }
    let report = Report::new(&items, None);
    let saved = Some(save(&report));
    Work::Scanned(Box::new(ScanResult {
        items,
        report,
        saved,
        empty,
        gaps: !gaps.is_empty(),
    }))
}

impl Job {
    /// `places` are where earlier scans and cleanups found something.
    pub(super) fn scan(
        demo: bool,
        readonly: bool,
        places: Vec<PathBuf>,
        projects: crate::Core::catalog::ScanScope,
    ) -> Self {
        Self::start(Task::Scan, move |cancel, tracker| {
            if demo {
                return Work::Scanned(Box::new(ScanResult::demo(demo_scan(cancel, tracker))));
            }
            let mut scan = engine::scan_with_progress(cancel, tracker, readonly, &projects);
            if scan.status == engine::ScanStatus::Complete {
                scan.empty.extend(engine::gone(places));
            }
            finish_scan(scan, cancel, tracker, storage::save_report)
        })
    }

    pub(super) fn clean(
        demo: bool,
        findings: Vec<Finding>,
        trash: bool,
        readonly: bool,
        projects: crate::Core::catalog::ScanScope,
    ) -> Self {
        Self::start(Task::Clean, move |cancel, tracker| {
            Work::Cleaned(if demo {
                demo_cleanup(&findings, trash, cancel, tracker)
            } else {
                engine::clean_with_progress(
                    &findings,
                    trash,
                    cancel,
                    tracker,
                    readonly,
                    crate::MainWindow::prompts::confirm_without_trash,
                    &projects,
                )
            })
        })
    }

    /// Move duplicate copies to the Trash.
    pub(super) fn trash(demo: bool, choices: Vec<Choice>) -> Self {
        Self::start(Task::Clean, move |cancel, tracker| {
            let (outcome, gone) = if demo {
                demo_trash(&choices, cancel, tracker)
            } else {
                duplicates::trash(
                    &choices,
                    cancel,
                    tracker,
                    crate::MainWindow::prompts::confirm_without_trash,
                )
            };
            Work::Trashed(outcome, gone)
        })
    }

    /// Move files and folders of a map to the Trash.
    pub(super) fn discard(demo: bool, items: Vec<Item>, map: Source) -> Self {
        Self::start(Task::Clean, move |cancel, tracker| {
            let (outcome, gone) = if demo {
                demo_discard(&items, cancel, tracker)
            } else {
                chosen::trash(
                    &items,
                    cancel,
                    tracker,
                    crate::MainWindow::prompts::confirm_without_trash,
                )
            };
            let left = map.without(&gone, outcome.bytes);
            Work::Discarded(outcome, left.map(Box::new))
        })
    }

    /// Replace duplicate copies with hard links.
    pub(super) fn link(demo: bool, choices: Vec<Choice>) -> Self {
        Self::start(Task::Link, move |cancel, tracker| {
            Work::Merged(if demo {
                demo_link(&choices, cancel, tracker)
            } else {
                duplicates::link(&choices, cancel, tracker)
            })
        })
    }

    /// Have Btrfs compress the files in these folders. Without a method, they
    /// are stored as before.
    pub(super) fn repack(demo: bool, places: Vec<Place>, method: Option<Method>) -> Self {
        let task = if method.is_some() {
            Task::Compress
        } else {
            Task::Decompress
        };
        Self::start(task, move |cancel, tracker| {
            let (outcome, changes) = if demo {
                demo_repack(&places, method, cancel, tracker)
            } else {
                compact::repack(&places, method, cancel, tracker)
            };
            Work::Repacked(outcome, changes, method)
        })
    }

    fn start(
        task: Task,
        work: impl FnOnce(&Arc<AtomicBool>, &Progress) -> Work + Send + 'static,
    ) -> Self {
        let cleaning = task.cleaning();
        let progress = Arc::new(if cleaning {
            Progress::interactive_cleanup()
        } else {
            Progress::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let tracker = progress.clone();
        let token = stop.clone();
        let spawned = thread::Builder::new()
            .name(if cleaning { "Cleanup" } else { "Scan" }.into())
            .spawn(move || work(&token, &tracker));
        let (handle, spawn_error) = match spawned {
            Ok(handle) => (Some(handle), None),
            Err(e) => (None, Some(e.to_string())),
        };
        Self {
            task,
            started: Instant::now(),
            progress,
            stop,
            handle,
            spawn_error,
        }
    }

    pub(super) fn cancel(&self) {
        self.progress.request_stop(&self.stop);
    }

    pub(super) fn refresh(&self, w: &MainWindow) {
        present(
            w,
            self.task,
            self.stop.load(Ordering::Acquire),
            &self.progress.snapshot(),
            self.started.elapsed().as_secs_f32(),
        );
    }

    pub(super) fn tick(&mut self, w: &MainWindow) -> Option<Result<Work, String>> {
        if let Some(e) = self.spawn_error.take() {
            return Some(Err(e));
        }
        if !self.handle.as_ref()?.is_finished() {
            self.refresh(w);
            return None;
        }
        let result = self
            .handle
            .take()?
            .join()
            .map_err(|_| t("The worker stopped unexpectedly. Scan again."));
        let stopped = self.stop.load(Ordering::Acquire);
        // Partial scans don't become a review. Completed removals still count if
        // the user stopped a cleanup before the last item was processed.
        Some(match result {
            Ok(Work::Failed(error)) => Err(t(error)),
            Ok(Work::Scanned(_)) if stopped => Ok(Work::Cancelled),
            Ok(work @ Work::Scanned(_)) => {
                let state = self.progress.snapshot();
                if let Some(error) = scan_error(&state) {
                    return Some(Err(t(error)));
                }
                // Publish the last snapshot even when the worker finished before
                // the first poll. Returning the data records the scan, not a page change.
                show_complete(w, &state);
                Ok(work)
            }
            Ok(
                work @ (Work::Cleaned(_)
                | Work::Trashed(..)
                | Work::Discarded(..)
                | Work::Merged(_)
                | Work::Repacked(..)),
            ) => {
                let (Work::Cleaned(outcome)
                | Work::Trashed(outcome, _)
                | Work::Discarded(outcome, _)
                | Work::Merged(Merged { outcome, .. })
                | Work::Repacked(outcome, ..)) = &work
                else {
                    return Some(Ok(work));
                };
                show_cleanup_end(w, &self.progress.snapshot(), outcome, stopped);
                if stopped && outcome.repacked.is_none() {
                    w.set_notice(
                        t("Cleanup stopped. The totals include completed operations.").into(),
                    );
                }
                Ok(work)
            }
            other => other,
        })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Keep a place for each category, even on a computer with no matching
/// locations.
const CATEGORIES: [&str; 16] = [
    "Temporary",
    "Browsers",
    "Applications",
    DEVELOPERS,
    PROJECTS,
    MODELS,
    CUSTOM,
    "Crash reports",
    "Shader caches",
    "Trash",
    "Steam games",
    "Old installers",
    "Large downloads",
    "Leftover app folders",
    SYSTEM,
    OLD,
];

/// The category whose row a group of locations is in.
fn category(group: &str) -> &str {
    match group {
        "Unverified app folders" => "Leftover app folders",
        _ => group,
    }
}

/// The rows of a scan. The categories come in the order in which they are
/// checked. Those without any locations follow, and are done with the scan.
fn scan_rows(state: &Status) -> Vec<ProgressRow> {
    if !state.ready {
        return Vec::new();
    }
    let mut rows: Vec<(&str, Group, bool)> = Vec::new();
    for (index, group) in state.groups.iter().enumerate() {
        let category = category(&group.name);
        let active = state.active == Some(index);
        let known = rows.iter_mut().find(|(other, ..)| *other == category);
        if let Some((_, sum, shown)) = known {
            sum.locations += group.locations;
            sum.finished += group.finished;
            sum.bytes = sum.bytes.saturating_add(group.bytes);
            *shown |= active;
        } else {
            rows.push((category, group.clone(), active));
        }
    }
    let over = state.active.is_none() && state.finished == state.total;
    for name in CATEGORIES {
        if rows.iter().all(|(other, ..)| *other != name) {
            let nothing = Group {
                name: name.into(),
                locations: 1,
                finished: over.into(),
                bytes: 0,
            };
            rows.push((name, nothing, false));
        }
    }
    rows.into_iter()
        .map(|(category, row, active)| {
            let partial = state.gaps.contains(&category);
            let done = row.finished == row.locations && !partial;
            ProgressRow {
                title: t(&row.name).into(),
                amount: if partial {
                    t("Partial").into()
                } else if done || row.bytes > 0 {
                    format_bytes(row.bytes).into()
                } else {
                    Default::default()
                },
                done,
                active,
            }
        })
        .collect()
}

fn present(w: &MainWindow, task: Task, stopping: bool, state: &Status, elapsed: f32) {
    let cleaning = task.cleaning();
    let data = w.global::<ProgressData>();
    data.set_task(task as i32);
    data.set_complete(false);
    data.set_cleanup_title(Default::default());
    data.set_cleanup_note(Default::default());
    data.set_saving(state.saving);
    let known = state.ready && state.total > 0;
    let fraction = if known {
        (state.finished as f64 / state.total as f64) as f32
    } else {
        0.0
    };
    data.set_drawing(symbol(task.drawing() as usize));
    data.set_turn(turn(known, elapsed));
    // The mark for a finished row, which is bolder than the one in a box.
    data.set_tick(symbol(17));
    data.set_cleaning(cleaning);
    data.set_stopping(stopping);
    data.set_known(known);
    data.set_fraction(fraction);
    data.set_amount(if cleaning || !state.ready {
        Default::default()
    } else {
        format_bytes(state.bytes).into()
    });
    let activity = if state.saving {
        t("Saving report…")
    } else if !state.ready {
        t(if matches!(task, Task::Compress | Task::Decompress) {
            "Looking for files…"
        } else if cleaning {
            "Rechecking selected locations…"
        } else {
            "Finding cleanup locations…"
        })
    } else if state.active.is_some() {
        format!(
            "{} {}",
            t(if cleaning { "Processing" } else { "Checking" }),
            state.location
        )
    } else {
        String::new()
    };
    data.set_activity(activity.into());
    let mut caption = String::new();
    if known && state.sized {
        caption = format!(
            "{} / {}",
            format_bytes(state.finished),
            format_bytes(state.total)
        );
    } else if known {
        let label = t(if cleaning {
            "Reviewed items processed"
        } else {
            "Locations checked"
        });
        caption = format!(
            "{label}  {} / {}",
            number(state.finished.into()),
            number(state.total.into())
        );
        if !cleaning && state.inspected > 0 {
            caption.push_str(&format!(
                "   ·   {}  {}",
                t("Entries examined"),
                number(state.inspected.into())
            ));
        }
    }
    data.set_caption(caption.into());
    let rows = if cleaning {
        Vec::new()
    } else {
        scan_rows(state)
    };
    // A large directory can update the examined count for many ticks before
    // any group changes. Keep the existing model and its scroll position.
    if !data.get_rows().iter().eq(rows.iter().cloned()) {
        data.set_rows(ModelRc::new(VecModel::from(rows)));
    }
}

fn show_complete(w: &MainWindow, state: &Status) {
    let mut completed = state.clone();
    completed.saving = false;
    present(w, Task::Scan, false, &completed, 0.);
    let data = w.global::<ProgressData>();
    if state.total == 0 {
        // A valid, empty catalogue has no denominator for the running meter.
        data.set_fraction(1.);
        data.set_known(true);
        data.set_caption(format!("{}  0 / 0", t("Locations checked")).into());
    }
    data.set_activity(t("No files were removed.").into());
    if state.readonly_leftovers {
        let note = t("Leftover folders containing read-only items were excluded.");
        let notice = w.get_notice();
        w.set_notice(if notice.is_empty() {
            note.into()
        } else {
            format!("{notice} {note}").into()
        });
    }
    data.set_complete(true);
}

pub(super) fn show_cleanup_end(w: &MainWindow, state: &Status, outcome: &Outcome, stopped: bool) {
    // Preserve the true processed fraction on cancellation. No timer advances
    // this page and there is no active job to repeat when the receipt opens.
    let task = match outcome.repacked.map(|done| done.change) {
        Some(Change::Compressed) => Task::Compress,
        Some(Change::Unpacked) => Task::Decompress,
        Some(Change::Linked) => Task::Link,
        None => Task::Clean,
    };
    present(w, task, false, state, 0.);
    let data = w.global::<ProgressData>();
    let title = if stopped && outcome.repacked.is_some() {
        "Stopped"
    } else if task == Task::Compress {
        "Compression complete"
    } else if task == Task::Decompress {
        "Decompression complete"
    } else if task == Task::Link {
        "Copies replaced"
    } else if stopped {
        "Cleanup stopped"
    } else if outcome.skipped != 0 {
        "Cleanup finished with skips"
    } else {
        "Cleanup complete"
    };
    data.set_cleanup_title(t(title).into());
    let (label, bytes) = if let Some(done) = outcome.repacked {
        let label = match done.change {
            Change::Compressed => "Freed by compression",
            Change::Unpacked => "Space taken up again",
            Change::Linked => "Freed by links",
        };
        (label, done.bytes)
    } else if outcome.bytes == 0 && outcome.trashed_files > 0 {
        ("Moved to the Trash", outcome.trashed_bytes)
    } else {
        ("Permanently removed", outcome.bytes)
    };
    data.set_activity(
        format!(
            "{}  {}   ·   {}  {}",
            t(label),
            format_bytes(bytes),
            t("Skipped"),
            number(outcome.skipped as u128)
        )
        .into(),
    );
    data.set_cleanup_note(
        t(if outcome.skipped != 0 {
            "Review the results to see what was skipped."
        } else if outcome.repacked.is_some() {
            "Your files open as before."
        } else {
            "Your cleanup results are ready."
        })
        .into(),
    );
    data.set_complete(true);
}

fn preview_findings() -> Vec<Finding> {
    // The review screenshot selects the first three installers in addition
    // to the scan defaults. Use this same set for progress and completion.
    let mut extras = 3;
    crate::Core::demo::findings()
        .into_iter()
        .filter(|row| {
            if super::cleanup::initial_selection(row) {
                return true;
            }
            if row.rule.action == Action::Installer && extras > 0 {
                extras -= 1;
                return true;
            }
            false
        })
        .collect()
}

pub(super) fn show_demo(w: &MainWindow, cleaning: bool) {
    let rows = if cleaning {
        preview_findings()
    } else {
        crate::Core::demo::findings()
    };
    let tracker = Progress::default();
    let units = |r: &Finding| if cleaning { demo_units(r) } else { 1 };
    tracker.prepare(rows.iter().map(|r| (r.rule.group.as_str(), units(r))));
    let target = tracker.snapshot().total * (if cleaning { 65 } else { 58 }) / 100;
    let mut done = 0;
    for row in &rows {
        tracker.start(&row.rule.group, &row.rule.display_label());
        if done + units(row) > target {
            tracker.advance(target - done);
            break;
        }
        done += units(row);
        if !cleaning {
            tracker.examine(row.files);
        }
        tracker.finish_location(done, row.bytes);
    }
    let task = if cleaning { Task::Clean } else { Task::Scan };
    present(w, task, false, &tracker.snapshot(), 0.0);
}

pub(super) fn show_scan_summary(w: &MainWindow) {
    let tracker = Progress::default();
    let rows = crate::Core::demo::findings();
    tracker.prepare(rows.iter().map(|r| (r.rule.group.as_str(), 1)));
    for (i, row) in rows.iter().enumerate() {
        tracker.start(&row.rule.group, &row.rule.display_label());
        tracker.examine(row.files);
        tracker.finish_location(i as u64 + 1, row.bytes);
    }
    show_complete(w, &tracker.snapshot());
}

pub(super) fn demo_result() -> Outcome {
    let mut result = Outcome::default();
    for row in preview_findings() {
        record_demo(&row, false, &mut result);
    }
    result
}

fn demo_scan(cancel: &AtomicBool, p: &Progress) -> Vec<Finding> {
    let pace = ScanPace::begin();
    let rows = crate::Core::demo::findings();
    p.prepare(rows.iter().map(|r| (r.rule.group.as_str(), 1)));
    for (i, row) in rows.iter().enumerate() {
        p.start(&row.rule.group, &row.rule.display_label());
        if !pace.checkpoint(i + 1, rows.len(), cancel) {
            return Vec::new();
        }
        p.examine(row.files);
        p.finish_location(i as u64 + 1, row.bytes);
    }
    rows
}

fn demo_units(r: &Finding) -> u64 {
    if r.rule.action.removes_files() || r.rule.action == Action::Trash {
        r.files.max(1)
    } else {
        1
    }
}

fn record_demo(row: &Finding, trash: bool, result: &mut Outcome) {
    match row.rule.action {
        Action::InspectOnly => (),
        Action::Trash
        | Action::System
        | Action::Tree
        | Action::Cache
        | Action::LauncherProfile
        | Action::Installer
        | Action::Leftover
        | Action::OwnFiles
        | Action::LargeDownload => {
            result.removed += row.files;
            if row.rule.action.trashes(trash) {
                result.trashed_files += row.files;
                result.trashed_bytes += row.bytes;
            } else {
                result.bytes += row.bytes;
            }
        }
        Action::Steam(_) => result.handoffs += 1,
        Action::DockerCache | Action::Packages | Action::Flatpak | Action::Snap => {
            result.system_actions += 1;
        }
    }
}

fn demo_cleanup(rows: &[Finding], trash: bool, cancel: &AtomicBool, p: &Progress) -> Outcome {
    let mut result = Outcome::default();
    let mut done = 0;
    p.prepare(rows.iter().map(|r| (r.rule.group.as_str(), demo_units(r))));
    let rows: Vec<_> = engine::cleanup_order(rows).collect();
    for (idx, &r) in rows.iter().enumerate() {
        p.start(&r.rule.group, &r.rule.display_label());
        if !p.pace_cleanup(idx + 1, rows.len(), cancel) {
            for row in &rows[idx..] {
                result.skip_cancelled(row);
            }
            break;
        }
        let before = result.bytes;
        record_demo(r, trash, &mut result);
        if result.bytes > before && r.rule.action != Action::Trash {
            result.recovered.push(crate::Core::history::Recovery::new(
                r,
                result.bytes - before,
            ));
        }
        done += demo_units(r);
        p.finish_location(done, result.bytes - before);
    }
    result
}

fn demo_trash(
    choices: &[Choice],
    cancel: &AtomicBool,
    p: &Progress,
) -> (Outcome, HashSet<PathBuf>) {
    let mut result = Outcome::default();
    let gone = demo_copies(choices, cancel, p, &mut result, |result, files, bytes| {
        result.removed += files;
        result.trashed_files += files;
        result.trashed_bytes += bytes;
    });
    (result, gone)
}

fn demo_discard(items: &[Item], cancel: &AtomicBool, p: &Progress) -> (Outcome, HashSet<PathBuf>) {
    let mut result = Outcome::default();
    let mut gone = HashSet::new();
    p.prepare([(chosen::GROUP, items.iter().map(|item| item.files).sum())]);
    let mut finished = 0;
    for (index, item) in items.iter().enumerate() {
        let name = item.path.to_string_lossy();
        p.start(chosen::GROUP, name.rsplit('/').next().unwrap_or(&name));
        if !p.pace_cleanup(index + 1, items.len(), cancel) {
            result.skipped = (items.len() - index) as u64;
            break;
        }
        result.removed += item.files;
        result.trashed_files += item.files;
        result.trashed_bytes += item.bytes;
        gone.insert(item.path.clone());
        finished += item.files;
        p.finish_location(finished, 0);
    }
    (result, gone)
}

fn demo_link(choices: &[Choice], cancel: &AtomicBool, p: &Progress) -> Merged {
    let mut result = Outcome::default();
    let mut done = Repacked::none(Change::Linked);
    let gone = demo_copies(choices, cancel, p, &mut result, |_, files, bytes| {
        done.files += files;
        done.bytes += bytes;
    });
    result.repacked = Some(done);
    let mut linked = Vec::new();
    for choice in choices {
        for twin in choice
            .going
            .iter()
            .filter(|twin| gone.contains(twin.path()))
        {
            let mut staying = choice.staying.iter();
            let kept = staying.find(|other| choice.symbolic || other.drive() == twin.drive());
            linked.extend(kept.map(|kept| kept.path().to_owned()));
        }
    }
    Merged::demo(result, gone, linked)
}

/// Go through the chosen copies of the demo. Returns the ones that are done.
fn demo_copies(
    choices: &[Choice],
    cancel: &AtomicBool,
    p: &Progress,
    result: &mut Outcome,
    mut done: impl FnMut(&mut Outcome, u64, u64),
) -> HashSet<PathBuf> {
    let mut gone = HashSet::new();
    let copies: Vec<_> = choices
        .iter()
        .flat_map(|choice| choice.going.iter().map(move |twin| (twin.path(), choice)))
        .collect();
    let total = copies.iter().map(|(_, choice)| choice.files()).sum();
    p.prepare([(duplicates::GROUP, total)]);
    let mut finished = 0;
    for (index, &(path, choice)) in copies.iter().enumerate() {
        let name = path.to_string_lossy();
        let leaf = name.rsplit('/').next().unwrap_or(&name);
        p.start(duplicates::GROUP, leaf);
        if !p.pace_cleanup(index + 1, copies.len(), cancel) {
            result.skipped = (copies.len() - index) as u64;
            break;
        }
        done(result, choice.files(), choice.bytes);
        gone.insert(path.to_owned());
        finished += choice.files();
        p.finish_location(finished, 0);
    }
    gone
}

fn demo_repack(
    places: &[Place],
    method: Option<Method>,
    cancel: &AtomicBool,
    p: &Progress,
) -> (Outcome, Vec<Changed>) {
    let mut done = Repacked::none(if method.is_some() {
        Change::Compressed
    } else {
        Change::Unpacked
    });
    let mut changes = Vec::new();
    let total: u64 = places.iter().map(|place| place.bytes).sum();
    p.prepare_bytes(compact::GROUP, places.len(), total);
    // A few steps in each folder, so the bar moves along with the files.
    const STEPS: u64 = 12;
    let mut finished = 0;
    'places: for (index, place) in places.iter().enumerate() {
        p.start(compact::GROUP, &place.name);
        for step in 0..STEPS {
            let step_number = index * STEPS as usize + step as usize + 1;
            if !p.pace_cleanup(step_number, places.len() * STEPS as usize, cancel) {
                break 'places;
            }
            p.advance(place.bytes / STEPS);
        }
        let bytes = method.map_or(place.saved, |method| place.gain(method));
        finished += place.bytes;
        done.files += place.bytes / 9_000_000;
        done.bytes += bytes;
        changes.push(Changed {
            path: place.path.clone(),
            bytes,
            left: 0.0,
        });
        p.finish_location(finished, bytes);
    }
    let outcome = Outcome {
        repacked: Some(done),
        ..Default::default()
    };
    (outcome, changes)
}

// Called on the single Slint test thread. Force the race where the worker
// has already exited before the event loop polls it for the first time.
#[cfg(test)]
pub(super) fn check_fast_scan(w: &MainWindow) {
    let finished = |run: fn(&Progress)| {
        let job = Job::start(Task::Scan, move |_, p| {
            run(p);
            Work::Scanned(Box::new(ScanResult::demo(vec![])))
        });
        let until = Instant::now() + std::time::Duration::from_secs(5);
        while !job.handle.as_ref().unwrap().is_finished() {
            assert!(Instant::now() < until);
            thread::yield_now();
        }
        job.refresh(w);
        job
    };
    let mut fast = finished(|p| {
        p.prepare([("Browsers", 1)]);
        p.start("Browsers", "Firefox");
        p.examine(31);
        p.finish_location(1, 0);
    });
    let data = w.global::<ProgressData>();
    assert!(matches!(fast.tick(w), Some(Ok(Work::Scanned(rows))) if rows.items.is_empty()));
    assert!(data.get_complete() && data.get_known());
    assert_eq!(data.get_fraction(), 1.);
    assert!(data.get_caption().contains("1 / 1") && data.get_caption().contains("31"));
    // The other categories have nothing on this computer, and were checked too.
    assert_eq!(data.get_rows().row_count(), CATEGORIES.len());
    assert_eq!(data.get_rows().row_data(0).unwrap().title, "Browsers");
    assert!(
        data.get_rows()
            .iter()
            .all(|row| row.done && row.amount == "0 B")
    );
    assert!(fast.tick(w).is_none());

    let mut empty = finished(|p| p.prepare([]));
    assert!(!data.get_complete());
    assert!(matches!(empty.tick(w), Some(Ok(Work::Scanned(rows))) if rows.items.is_empty()));
    assert!(data.get_complete() && data.get_caption().contains("0 / 0"));
    assert_eq!(data.get_rows().row_count(), CATEGORIES.len());
    assert!(data.get_rows().iter().all(|row| row.done && !row.active));
    let mut cancelled = finished(|p| p.prepare([]));
    cancelled.cancel();
    assert!(matches!(cancelled.tick(w), Some(Ok(Work::Cancelled))));
    assert!(!data.get_complete());

    let mut incomplete = finished(|p| p.prepare([("Browsers", 1)]));
    assert!(matches!(incomplete.tick(w), Some(Err(_))));
    let mut failed = finished(|p| p.fail(NO_LOCATIONS));
    assert!(matches!(failed.tick(w), Some(Err(e)) if e == t(NO_LOCATIONS)));
    assert!(!data.get_complete());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_always_has_sixteen_rows() {
        let row = |rows: &[ProgressRow], title: &str| {
            let title = t(title);
            let found = rows.iter().find(|row| row.title == title);
            found.unwrap_or_else(|| panic!("{title}")).clone()
        };
        let scan = Progress::default();
        assert!(scan_rows(&scan.snapshot()).is_empty());
        scan.prepare([
            (SYSTEM, 1),
            (SYSTEM, 1),
            ("Temporary", 1),
            ("Unverified app folders", 1),
        ]);
        scan.start(SYSTEM, "Packages");
        scan.finish_location(1, 5);
        scan.start(SYSTEM, "Logs");
        let rows = scan_rows(&scan.snapshot());
        assert_eq!(rows.len(), 16);
        let shared = row(&rows, SYSTEM);
        assert!(shared.active && !shared.done && shared.amount == "5 B");
        assert_eq!(rows[0], shared);
        assert_eq!(rows[2], row(&rows, "Unverified app folders"));
        // Nothing is said about the others before the end.
        let games = row(&rows, "Steam games");
        assert!(!games.active && !games.done && games.amount.is_empty());
        scan.finish_location(2, 7);
        for (done, name) in [(3, "Temporary"), (4, "Unverified app folders")] {
            scan.start(name, "Folder");
            scan.finish_location(done, 0);
        }
        let rows = scan_rows(&scan.snapshot());
        assert_eq!(rows.len(), 16);
        assert!(rows.iter().all(|row| row.done && !row.active));
        assert_eq!(row(&rows, SYSTEM).amount, "12 B");
        assert_eq!(row(&rows, "Steam games").amount, "0 B");
        // The demo has something in every category.
        let demo: HashSet<_> = crate::Core::demo::findings()
            .iter()
            .map(|found| found.rule.group.clone())
            .collect();
        assert_eq!(demo, CATEGORIES.map(String::from).into());
    }

    #[test]
    fn live_scan_saves_only_cleanup_findings() {
        use std::fs;
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir =
            crate::Core::tests_folder().join(format!("spaceclarity-job-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Fixture(dir);
        let tracker = Progress::default();
        tracker.prepare([]);
        let stop = AtomicBool::new(false);
        let work = finish_scan(
            complete(crate::Core::demo::findings()),
            &stop,
            &tracker,
            |report| {
                let state = tracker.snapshot();
                assert!(state.saving);
                assert!(report.space_map.is_none());
                tracker.request_stop(&stop);
                assert!(!stop.load(Ordering::Acquire));
                let path = fixture.0.join("cleanup.axn2");
                storage::write_report(&path, report)?;
                Ok(path)
            },
        );
        let Work::Scanned(scan) = work else {
            panic!("expected a cleanup scan")
        };
        let saved = storage::read_report(&scan.saved.unwrap().unwrap()).unwrap();
        assert_eq!(scan.report, saved);
        assert!(!saved.findings.is_empty());
        assert!(saved.space_map.is_none());
    }

    #[test]
    fn demo_scan_has_cleanup_findings_without_a_map_or_automatic_save() {
        let scan = ScanResult::demo(crate::Core::demo::findings());
        assert!(!scan.report.findings.is_empty());
        assert!(scan.report.space_map.is_none());
        assert!(scan.saved.is_none());
    }

    fn complete(findings: Vec<Finding>) -> engine::Scan {
        engine::Scan {
            findings,
            status: engine::ScanStatus::Complete,
            empty: vec![],
            gaps: vec![],
        }
    }

    #[test]
    fn a_folder_from_settings_that_cannot_be_searched_does_not_cost_the_report() {
        let tracker = Progress::default();
        tracker.prepare([("Browsers", 1), (PROJECTS, 1)]);
        tracker.note_gaps(&[PROJECTS, CUSTOM]);
        for (index, name) in ["Browsers", PROJECTS].into_iter().enumerate() {
            tracker.start(name, "Place");
            tracker.finish_location(index as u64 + 1, 5);
        }
        for row in scan_rows(&tracker.snapshot()) {
            let gap = [t(PROJECTS), t(CUSTOM)].contains(&row.title.to_string());
            assert_eq!(
                (row.done, row.amount == t("Partial")),
                (!gap, gap),
                "{}",
                row.title
            );
        }
        let mut scan = complete(crate::Core::demo::findings());
        scan.gaps = vec![PROJECTS];
        let mut saved = 0;
        let work = finish_scan(scan, &AtomicBool::new(false), &tracker, |_| {
            saved += 1;
            Ok("report.axn2".into())
        });
        assert!(matches!(work, Work::Scanned(result) if result.gaps && result.saved.is_some()));
        assert_eq!(saved, 1);
        // The next scan starts without them.
        tracker.prepare([]);
        assert!(tracker.snapshot().gaps.is_empty());
    }

    #[test]
    fn only_complete_scans_publish_whatever_the_progress_shows() {
        let tracker = Progress::default();
        tracker.prepare([]);
        let stop = AtomicBool::new(false);
        let run = |findings: Vec<Finding>, status| {
            let scan = engine::Scan {
                findings,
                status,
                empty: vec![],
                gaps: vec![],
            };
            finish_scan(scan, &stop, &tracker, |_| panic!("must not save"))
        };
        for findings in [vec![], crate::Core::demo::findings()] {
            for status in [engine::ScanStatus::Partial, engine::ScanStatus::Failed] {
                assert!(matches!(run(findings.clone(), status), Work::Failed(_)));
            }
            let stopped = run(findings, engine::ScanStatus::Cancelled);
            assert!(matches!(stopped, Work::Cancelled));
        }
        assert!(!tracker.snapshot().saving);
    }

    #[test]
    fn cancelled_and_incomplete_scans_never_publish() {
        let tracker = Progress::default();
        let stop = AtomicBool::new(false);
        let run = || {
            finish_scan(complete(vec![]), &stop, &tracker, |_| {
                panic!("must not save")
            })
        };
        assert!(matches!(run(), Work::Failed(_)));
        tracker.prepare([]);
        tracker.request_stop(&stop);
        assert!(!tracker.begin_save(&stop));
        assert!(matches!(run(), Work::Cancelled));
    }

    #[test]
    fn write_failure_retains_cleanup_findings_for_review() {
        let tracker = Progress::default();
        tracker.prepare([]);
        let result = finish_scan(
            complete(crate::Core::demo::findings()),
            &AtomicBool::new(false),
            &tracker,
            |_| Err(std::io::ErrorKind::PermissionDenied.into()),
        );
        let Work::Scanned(scan) = result else {
            panic!("cleanup results should be retained")
        };
        assert!(!scan.items.is_empty());
        assert!(scan.report.space_map.is_none());
        assert!(!scan.report.findings.is_empty());
        assert_eq!(
            scan.saved.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn cancelled_demo_counts_remaining_items_without_removing_any() {
        let rows = preview_findings();
        let tracker = Progress::default();
        let summary = demo_cleanup(&rows, false, &AtomicBool::new(true), &tracker);
        assert_eq!(summary.skipped, tracker.snapshot().total);
        assert!(summary.skipped > 0);
        assert_eq!(
            (summary.bytes, summary.removed, summary.system_actions),
            (0, 0, 0)
        );
    }

    #[test]
    fn preview_matches_review_and_distinguishes_trashed_files() {
        let selected = preview_findings();
        let expected = demo_result();
        let mut trashed = Outcome::default();
        for row in &selected {
            record_demo(row, true, &mut trashed);
        }
        assert_eq!(trashed.trashed_files, 3);
        assert_eq!(expected.bytes, trashed.bytes + trashed.trashed_bytes);
        assert_eq!(expected.removed, trashed.removed);
        assert_eq!(expected.handoffs, 0);
        assert_eq!(expected.system_actions, 0);
    }

    #[test]
    fn mixed_trash_and_download_simulation_keeps_new_trashing_separate() {
        let all = crate::Core::demo::findings();
        let one = |a| all.iter().find(|r| r.rule.action == a).unwrap().clone();
        let rows = [one(Action::Installer), one(Action::Trash)];
        let result = demo_cleanup(&rows, true, &AtomicBool::new(false), &Progress::default());
        assert_eq!(result.bytes, rows[1].bytes);
        assert_eq!(result.permanently_removed_files(), rows[1].files);
        assert_eq!(result.trashed_bytes, rows[0].bytes);
        assert_eq!(result.trashed_files, rows[0].files);
        assert!(result.recovered.is_empty());
    }

    #[test]
    fn files_of_the_system_count_as_deleted_and_packages_as_actions() {
        let all = crate::Core::demo::findings();
        let of = |action| -> Vec<Finding> {
            let found = all.iter().filter(|f| f.rule.action == action);
            found.cloned().collect()
        };
        let other: Vec<_> = [Action::Packages, Action::Flatpak, Action::Snap]
            .into_iter()
            .flat_map(of)
            .collect();
        let result = demo_cleanup(&other, true, &AtomicBool::new(false), &Progress::default());
        assert_eq!(result.system_actions, other.len() as u64);
        assert_eq!(
            (result.bytes, result.trashed_bytes, result.skipped),
            (0, 0, 0)
        );
        let selected = of(Action::System);
        assert!(selected.len() > 1);
        assert!(
            preview_findings()
                .iter()
                .all(|f| !matches!(f.rule.group.as_str(), SYSTEM | OLD))
        );
        let files = selected.iter().map(|f| f.files).sum::<u64>();
        let bytes = selected.iter().map(|f| f.bytes).sum::<u64>();
        for trash in [true, false] {
            let tracker = Progress::default();
            let result = demo_cleanup(&selected, trash, &AtomicBool::new(false), &tracker);
            assert_eq!(result.bytes, bytes);
            assert_eq!(result.permanently_removed_files(), files);
            assert_eq!(result.trashed_bytes, 0);
            assert_eq!(result.handoffs, 0);
            assert_eq!(result.skipped, 0);
            let progress = tracker.snapshot();
            assert_eq!((progress.finished, progress.total), (files, files));
        }
    }

    #[test]
    fn leftovers_of_apps_follow_the_same_trash_choice_as_downloads() {
        let all = crate::Core::demo::findings();
        let one = |action| {
            all.iter()
                .find(|f| f.rule.action == action)
                .unwrap()
                .clone()
        };
        let selected = [
            one(Action::Leftover),
            one(Action::Installer),
            one(Action::LargeDownload),
        ];
        let bytes = selected.iter().map(|f| f.bytes).sum::<u64>();
        let files = selected.iter().map(|f| f.files).sum::<u64>();
        for trash in [false, true] {
            let progress = Progress::default();
            let result = demo_cleanup(&selected, trash, &AtomicBool::new(false), &progress);
            let snapshot = progress.snapshot();
            assert_eq!((snapshot.finished, snapshot.total), (files, files));
            assert_eq!(result.removed, files);
            assert_eq!(result.skipped, 0);
            assert_eq!(result.bytes, if trash { 0 } else { bytes });
            assert_eq!(result.trashed_bytes, if trash { bytes } else { 0 });
            assert_eq!(result.trashed_files, if trash { files } else { 0 });
            assert_eq!(
                result.recovered.len(),
                if trash { 0 } else { selected.len() }
            );
        }
    }

    #[test]
    fn what_is_only_shown_has_no_simulated_savings() {
        let mut item = crate::Core::demo::findings()
            .into_iter()
            .find(|f| f.rule.action == Action::Leftover)
            .unwrap();
        item.rule.action = Action::InspectOnly;
        let mut result = Outcome::default();
        record_demo(&item, true, &mut result);
        record_demo(&item, false, &mut result);
        assert_eq!(
            (
                result.bytes,
                result.removed,
                result.trashed_bytes,
                result.trashed_files
            ),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn dropping_job_waits_for_worker_shutdown() {
        let stopped = Arc::new(AtomicBool::new(false));
        let observed = stopped.clone();
        let job = Job::start(Task::Scan, move |token, _| {
            while !token.load(Ordering::Acquire) {
                thread::yield_now();
            }
            observed.store(true, Ordering::Release);
            Work::Cancelled
        });
        drop(job);
        assert!(stopped.load(Ordering::Acquire));
    }
}
