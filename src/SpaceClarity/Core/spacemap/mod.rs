//! What is on a drive or in a folder, and how much space it takes up.
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::fs;
pub(crate) mod closed;
pub(crate) mod folders;
pub(crate) mod kinds;
pub(crate) mod purpose;
mod update;
pub(crate) mod walk;

use crate::Core::{
    catalog::{LeftOut, MAX_LEFT_OUT},
    platform::{
        drives::{self, Extent},
        owner::Owner,
    },
    threads::{self, Lanes, Plan},
};
pub(crate) use folders::{
    DirGuard, Entry, Frame, Inside, Listed, OTHER_DRIVE, hold_directories, inventory_error,
    revalidate_directories,
};
use folders::{Elsewhere, Record, SNAPSHOT, changed_directory, invalid_directory};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use walk::{Begin, Folder as OpenFolder, Opened, Parts, Step, Survey};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    /// What everything in this folder takes up on the drive.
    pub bytes: u64,
    pub files: u64,
    /// Already included in bytes/files. The chart separates these children
    /// from files directly in the folder, even in a reopened report.
    #[serde(default, skip_serializing_if = "zero")]
    pub grouped_bytes: u64,
    #[serde(default, skip_serializing_if = "zero")]
    pub grouped_files: u64,
}

fn zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Coverage {
    pub links: u64,
    pub metadata: u64,
    pub denied: u64,
    pub busy: u64,
    pub changed: u64,
    pub cloud: u64,
    pub other: u64,
    pub compacted: u64,
    /// Folders that Settings left out. Comparisons need to know where.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct MapNote {
    pub path: String,
    pub reason: &'static str,
    pub category: i32,
    pub kind: &'static str,
    pub os_error: Option<i32>,
}

// Display data only. No saved path or error message is sent to the Shell.
// The codes are independent of the locale in use when the map was written.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Unreadable {
    path: String,
    cause: u8,
    kind: u8,
    os_error: i32, // 0 when the directory record had no native error code.
}

// Stable identifiers in an AXON map. Directory enumeration errors may
// only identify a containing folder, not the type of an unseen child.
const FOLDER: u8 = 1;
const FILE: u8 = 2;
const DEVICE: u8 = 3;
const ENTRY: u8 = 4;

/// A saved record of a folder the map could not open.
#[cfg(test)]
pub(crate) fn sample_gap(path: &str) -> Unreadable {
    Unreadable {
        path: path.into(),
        cause: Gap::Denied as u8,
        kind: FOLDER,
        os_error: 5,
    }
}

/// A saved record of a file whose size the file system didn't tell.
#[cfg(test)]
pub(crate) fn sample_file_gap(path: &str) -> Unreadable {
    Unreadable {
        cause: Gap::Unreadable as u8,
        kind: FILE,
        os_error: 0,
        ..sample_gap(path)
    }
}

/// What a map could not read, from `SpaceMap::gaps`. Everything is kept by its
/// `gap_key`.
#[derive(Default)]
pub(crate) struct MapGaps {
    /// Folders that contain an unreadable entry, however deep.
    around: HashSet<String>,
    /// The entries themselves. What is in one of them isn't known either.
    entries: HashSet<String>,
    /// Folders with a file, or something that may be one, of unknown size.
    unsized_files: HashSet<String>,
}

impl MapGaps {
    pub(crate) fn contains(&self, folder: &str) -> bool {
        !self.around.is_empty() && self.around.contains(&gap_key(folder))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.around.is_empty()
    }

    /// What is unknown about the folder with this `gap_key`: something in it
    /// at any depth, its own listing, and the sizes of files directly in it.
    pub(crate) fn about(&self, key: &str) -> (bool, bool, bool) {
        (
            self.around.contains(key),
            self.entries.contains(key),
            self.unsized_files.contains(key),
        )
    }
}

// Unreadable entries are saved after `safe_display`, so folders are matched
// against them the same way. Names that only look alike are both uncertain.
pub(crate) fn gap_key(path: &str) -> String {
    crate::Core::storage::map_key(&safe_display(path))
}

/// The key followed by the key of each folder above it, ending at the root.
fn key_ancestors(key: &str) -> impl Iterator<Item = &str> {
    let root = match key.as_bytes() {
        [_, b':', b'/', ..] => 3,
        [b'/', ..] => 1,
        _ => 0,
    };
    // A normalised key uses only forward slashes. Elsewhere, a backslash in a
    // Unix name is part of the name.
    let separators: &[char] = if root == 0 { &['/', '\\'] } else { &['/'] };
    std::iter::once(key)
        .chain(
            key.match_indices(separators)
                .rev()
                .map(|(i, _)| i)
                .filter(move |&i| i >= root && i > 0)
                .map(move |i| &key[..i]),
        )
        .chain((root > 0 && key.len() > root).then(|| &key[..root]))
}

/// What separates the folders in a path. A map can come from Windows. On Linux
/// a backslash is part of a name.
pub(crate) fn separators(path: &str) -> &'static [char] {
    if path.starts_with('/') {
        &['/']
    } else {
        &['/', '\\']
    }
}

/// The name of a file or a folder, without the folders that it is in.
pub(crate) fn leaf(path: &str) -> &str {
    let separators = separators(path);
    let name = path.trim_end_matches(separators).rsplit(separators).next();
    name.unwrap_or(path)
}

pub(crate) fn safe_display(name: &str) -> String {
    name.replace(|c:char| c.is_control() || matches!(c,'\u{061c}'|'\u{200e}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'),"�")
}

impl Unreadable {
    fn as_note(&self) -> Option<MapNote> {
        let gap = Gap::decode(self.cause)?;
        let kind = match self.kind {
            FOLDER => "Folder",
            FILE => "File",
            DEVICE => "Device",
            ENTRY => "Entry",
            _ => return None,
        };
        if self.path.is_empty() {
            return None;
        }
        Some(MapNote {
            path: safe_display(&self.path),
            reason: gap.reason(),
            kind,
            category: gap.category(),
            os_error: (self.os_error != 0).then_some(self.os_error),
        })
    }
}

/// What a scan says about something that was no ordinary file or folder.
#[derive(Debug, Deserialize, Serialize)]
enum Said {
    Gap {
        path: String,
        gap: u8,
        kind: u8,
        os_error: Option<i32>,
    },
    /// Another drive is mounted here.
    Drive(String),
    Snapshot(String),
    /// Settings leaves this folder out.
    Excluded(String),
    /// This folder is counted with the one above.
    Grouped(String),
    /// A name that can't be represented has no row of its own.
    Nameless,
}

#[derive(Default)]
struct Notes {
    errors: Vec<Unreadable>,
    extra: Vec<MapNote>,
}

/// Why nothing in a folder was read.
pub(crate) const EXCLUDED: &str = "Excluded in Settings.";

impl Notes {
    fn info(&mut self, path: &Path, kind: &'static str, reason: &'static str) {
        let name = path.to_string_lossy();
        self.extra.push(MapNote {
            path: safe_display(&name),
            reason,
            kind,
            category: 0,
            os_error: None,
        });
    }

    fn issue(&mut self, path: &Path, gap: Gap, kind: u8, os_error: Option<i32>) {
        let name = safe_display(&path.to_string_lossy());
        self.errors.push(Unreadable {
            path: name,
            cause: gap as u8,
            kind,
            os_error: os_error.unwrap_or(0),
        });
    }

    fn finish(self, map: &mut SpaceMap) -> Vec<MapNote> {
        let mut live = Vec::with_capacity(self.errors.len() + self.extra.len());
        live.extend(self.errors.iter().filter_map(Unreadable::as_note));
        map.unreadable = self.errors;
        live.extend(self.extra);
        live
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Gap {
    Denied = 2,
    Busy = 3,
    Changed = 4,
    Cloud = 5,
    Other = 6,
    Device = 7,
    Unreadable = 8,
}
impl Gap {
    fn decode(code: u8) -> Option<Self> {
        Some(match code {
            2 => Self::Denied,
            3 => Self::Busy,
            4 => Self::Changed,
            5 => Self::Cloud,
            6 => Self::Other,
            7 => Self::Device,
            8 => Self::Unreadable,
            _ => return None,
        })
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Cloud => "Cloud folder contents could not be verified locally.",
            Self::Device => "Device entry with no readable file size.",
            Self::Unreadable => "The file system could not provide a size.",
            Self::Denied => "Your account has no access to this location.",
            Self::Busy => "This location was in use.",
            Self::Changed => "The entry changed during the scan.",
            Self::Other => "The entry could not be read.",
        }
    }
    fn category(self) -> i32 {
        (self as i32).min(6)
    }

    fn counter(self, c: &mut Coverage) -> &mut u64 {
        match self {
            Self::Cloud => &mut c.cloud,
            Self::Denied => &mut c.denied,
            Self::Busy => &mut c.busy,
            Self::Changed => &mut c.changed,
            Self::Device | Self::Unreadable | Self::Other => &mut c.other,
        }
    }
    fn from_io(e: &io::Error) -> Self {
        match e.raw_os_error() {
            // Too many files are open, here or on the whole computer.
            Some(libc::EMFILE | libc::ENFILE) => return Self::Busy,
            Some(libc::ELOOP | libc::ESTALE) => return Self::Changed,
            _ => {}
        }
        match e.kind() {
            io::ErrorKind::WouldBlock
            | io::ErrorKind::ResourceBusy
            | io::ErrorKind::Interrupted => Self::Busy,
            io::ErrorKind::PermissionDenied if e.raw_os_error().is_some() => Self::Denied,
            io::ErrorKind::PermissionDenied
            | io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory => Self::Changed,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq)]
pub struct BigFile {
    pub path: String,
    pub bytes: u64,
    /// The day of the last change, as `day` counts them. Only a live map
    /// knows it. Zero is an unknown day.
    #[serde(skip)]
    pub changed: u32,
    /// Only a live map knows this too.
    #[serde(skip)]
    pub owner: Owner,
}

/// Reports keep the name and the size of a file.
impl PartialEq for BigFile {
    fn eq(&self, other: &Self) -> bool {
        (&self.path, self.bytes) == (&other.path, other.bytes)
    }
}

/// The day of a time in nanoseconds since 1970. Days are counted from the
/// beginning of 1601, as in the maps of the Windows version.
fn day(time: u64) -> u32 {
    (time / (86_400 * 1_000_000_000)) as u32 + DAYS_TO_1970
}

const DAYS_TO_1970: u32 = 134_774;

/// This day, counted like the days of the last changes.
pub(crate) fn today() -> u32 {
    (crate::Core::now() / 86_400) as u32 + DAYS_TO_1970
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct SpaceMap {
    pub root: String,
    pub bytes: u64,
    pub files: u64,
    #[serde(default)]
    pub coverage: Coverage,
    /// Unmeasured entries. Earlier reports also included links and omitted subtrees.
    pub skipped: u64,
    /// Older AXON reports have no flag. Keep them readable without guessing why they skipped files.
    #[serde(default)]
    pub truncated: bool,
    pub folders: Vec<Folder>,
    /// The live map has a full index. Saved maps may list just the largest files.
    pub largest: Vec<BigFile>,
    /// A second index into the same measured files, including in older reports.
    /// These bytes are already part of the root total. Never a cleanup request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system_files: Vec<BigFile>,
    /// What is in use on a drive of this computer at the end of a scan. Folder
    /// scans and older reports omit this value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unreadable: Vec<Unreadable>,
}

// A report can come from the Windows version, so its drives are known here too.
// A file with the same name inside another folder has no special status.
fn drive_and_tail(path: &str) -> Option<(u8, &str)> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    match path.as_bytes() {
        [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => {
            Some((letter.to_ascii_uppercase(), &path[3..]))
        }
        _ => None,
    }
}

fn drive_root(root: &str) -> Option<u8> {
    let (drive, rest) = drive_and_tail(root)?;
    rest.is_empty().then_some(drive)
}

/// Whether a saved map can be one of a whole drive. On Linux, that can be
/// mounted in any folder.
fn may_be_drive(root: &str) -> bool {
    root.starts_with('/') || drive_root(root).is_some()
}

/// Files that the system uses as memory, by their places on its drive. The
/// first ones are those of Windows.
const SYSTEM_NAMES: [&str; 8] = [
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "swapfile",
    "swap.img",
    "swap/swapfile",
    "var/swapfile",
    "var/swap",
];
const OF_WINDOWS: usize = 3;

fn system_index(root: &str, path: &str) -> Option<usize> {
    if root == "/" {
        let name = path.strip_prefix('/')?;
        let found = SYSTEM_NAMES[OF_WINDOWS..].iter().position(|s| *s == name);
        return found.map(|index| index + OF_WINDOWS);
    }
    let (letter, name) = drive_and_tail(path)?;
    if drive_root(root)? != letter {
        return None;
    }
    SYSTEM_NAMES[..OF_WINDOWS]
        .iter()
        .position(|s| s.eq_ignore_ascii_case(name))
}

pub(crate) fn system_file(root: &str, path: &str) -> bool {
    system_index(root, path).is_some()
}

impl SpaceMap {
    // A short file list does not mean any folder totals were omitted.
    // Keep summary reports eligible for folder-by-folder comparisons.
    pub(crate) fn partial_index(&self) -> bool {
        (self.largest.len() as u64) < self.files
    }

    pub(crate) fn report_summary(&self) -> String {
        format!(
            "{}  {} / {}",
            crate::Core::localise::t("File names recorded"),
            crate::Core::number(self.largest.len() as u128),
            crate::Core::number(self.files.into()),
        )
    }

    fn record_system_file(&mut self, path: &str, bytes: u64) {
        let Some(index) = system_index(&self.root, path) else {
            return;
        };
        if !self
            .system_files
            .iter()
            .any(|file| system_index(&self.root, &file.path) == Some(index))
        {
            self.system_files.push(BigFile {
                path: path.to_owned(),
                bytes,
                ..Default::default()
            });
        }
    }

    // Saved maps can arrive from another computer. Reject inconsistent additions
    // before presenting them as a separate slice. Never query a saved drive.
    pub(crate) fn valid_drive_summary(&self) -> bool {
        if self.used_bytes.is_some() && !may_be_drive(&self.root) {
            return false;
        }
        if self.system_files.len() > SYSTEM_NAMES.len()
            || self.system_files.len() as u64 > self.files
            || self.coverage.excluded.len() > MAX_LEFT_OUT
        {
            return false;
        }
        let mut seen = [false; SYSTEM_NAMES.len()];
        let mut remaining = self.bytes;
        for item in &self.system_files {
            let Some(i) = system_index(&self.root, &item.path) else {
                return false;
            };
            if seen[i] || item.bytes > remaining {
                return false;
            }
            seen[i] = true;
            remaining -= item.bytes;
        }
        true
    }

    fn gap(&mut self, notes: &mut Notes, path: &Path, gap: Gap, kind: u8, os_error: Option<i32>) {
        self.skipped += 1;
        *gap.counter(&mut self.coverage) += 1;
        notes.issue(path, gap, kind, os_error);
    }

    /// Whether every unmeasured entry has a saved path. Reports from earlier
    /// versions count their gaps without saying where they were.
    pub(crate) fn gaps_located(&self) -> bool {
        self.unreadable.len() as u64 >= self.skipped
    }

    /// Folders whose totals may be missing data: every folder that contains an
    /// entry the scan could not read, up to the root. Without saved paths only
    /// the root is known to be affected. See `gaps_located`.
    pub(crate) fn gaps(&self) -> MapGaps {
        let mut gaps = MapGaps::default();
        if self.skipped == 0 {
            return gaps;
        }
        gaps.around.insert(gap_key(&self.root));
        if self.gaps_located() {
            for row in &self.unreadable {
                let key = gap_key(&row.path);
                // A folder already present brought its own ancestors with it.
                for folder in key_ancestors(&key) {
                    if !gaps.around.insert(folder.to_owned()) {
                        break;
                    }
                }
                if row.kind != FOLDER
                    && let Some(folder) = key_ancestors(&key).nth(1)
                {
                    gaps.unsized_files.insert(folder.to_owned());
                }
                gaps.entries.insert(key);
            }
        }
        gaps
    }

    /// What could not be read, or the folder that has something unknown in it.
    pub(crate) fn unread(&self) -> impl Iterator<Item = &str> {
        self.unreadable.iter().map(|row| row.path.as_str())
    }

    pub(crate) fn saved_notes(&self) -> Vec<MapNote> {
        // Ignore imported codes that do not correspond to the report's
        // counters. Never manufacture a path to fill in a missing record.
        let mut counts = self.coverage.clone();
        let mut result = Vec::new();
        for row in &self.unreadable {
            if result.len() as u64 >= self.skipped {
                break;
            }
            let Some(gap) = Gap::decode(row.cause) else {
                continue;
            };
            let count = gap.counter(&mut counts);
            if *count == 0 {
                continue;
            }
            if let Some(note) = row.as_note() {
                *count -= 1;
                result.push(note);
            }
        }
        let excluded = self.coverage.excluded.iter().map(|path| MapNote {
            path: safe_display(path),
            reason: EXCLUDED,
            kind: "Folder",
            category: 0,
            os_error: None,
        });
        result.extend(excluded);
        result
    }
}

#[cfg(test)]
impl SpaceMap {
    fn children(&self, path: &Path) -> Vec<&Folder> {
        let mut children: Vec<_> = self
            .folders
            .iter()
            .filter(|folder| Path::new(&folder.path).parent() == Some(path))
            .collect();
        children.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
        children
    }
}

fn cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "space scan cancelled",
        ))
    } else {
        Ok(())
    }
}

// Sort in place. Reuse each enumerated path allocation for the report so a
// large drive needs neither a second heap of paths nor a second sorted copy.
fn sort_files(rows: &mut [BigFile]) {
    threads::sort(rows, |a, b| {
        b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path))
    });
}

fn measured_file(file: Listed) -> Option<BigFile> {
    Some(BigFile {
        path: file.path.into_os_string().into_string().ok()?,
        bytes: file.bytes,
        changed: day(file.changed),
        owner: Owner::new(file.owner),
    })
}

/// Read just the immediate files of a live map folder. Never pass a saved
/// report path here. Re-reading a live folder reflects changes since the scan.
pub(crate) fn direct_files(path: &Path, stop: &AtomicBool) -> io::Result<(Vec<BigFile>, u64)> {
    cancelled(stop)?;
    let ancestors = hold_directories(path)?;
    let mut frame = Frame::open(path)?;
    let mut files = Vec::new();
    let mut skipped = 0;
    loop {
        cancelled(stop)?;
        match frame.entries.next_record(&frame.guard)? {
            None => break,
            Some(Record::Away(..)) => continue,
            Some(Record::Failed(..)) => skipped += 1,
            Some(Record::Entry(entry)) => match entry {
                Entry::Directory(..) | Entry::Link(_) | Entry::Special(_) => continue,
                Entry::Skipped => skipped += 1,
                Entry::File(file) => match measured_file(file) {
                    Some(row) => files.push(row),
                    None => skipped += 1,
                },
            },
        }
    }
    frame.guard.revalidate()?;
    revalidate_directories(&ancestors)?;
    drop(frame);
    drop(ancestors);
    cancelled(stop)?;
    sort_files(&mut files);
    cancelled(stop)?;
    Ok((files, skipped))
}

/// Run a command-line inventory without the interactive detail list. The
/// folders in `without` are left out, unless `root` itself is one.
pub(crate) fn scan_for_report(
    root: &Path,
    cancel: &AtomicBool,
    without: &LeftOut,
) -> io::Result<SpaceMap> {
    scan_watched(root, cancel, &Watch::default(), without).map(|(map, _)| map)
}

#[cfg(test)]
pub(crate) fn scan(root: &Path, cancel: &AtomicBool) -> io::Result<SpaceMap> {
    scan_for_report(root, cancel, &LeftOut::default())
}

/// How far along a scan is, for a window to show.
pub(crate) struct Watch {
    done: AtomicU64,
    total: AtomicU64,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            done: AtomicU64::new(0),
            // Nothing is done yet, whatever there is to do.
            total: AtomicU64::new(u64::MAX),
        }
    }
}

impl Watch {
    /// There is this much to do. Zero if nobody knows.
    fn begin(&self, total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    fn add(&self, done: u64) {
        self.done.fetch_add(done, Ordering::Relaxed);
    }

    pub(crate) fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Everything has been read. What is left takes a moment.
    fn finish(&self) {
        self.begin(1);
        self.add(1);
    }

    /// The part that is done, from 0 to 1. Only a scan that has read everything
    /// gets to 1: a drive's files can take up more than its used space.
    pub(crate) fn share(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed);
        match total {
            0 => None,
            1 => Some(done.min(1) as f32),
            _ => Some((done as f64 / total as f64).min(0.99) as f32),
        }
    }
}

/// Where to begin. If a folder's number is known, only that one will do.
type Root = (PathBuf, Option<u64>);

/// Reads a drive or folders for the map.
struct Mapper<'a> {
    roots: &'a [Root],
    extent: &'a Extent,
    /// Attempts left at locations that are briefly in use.
    retries: AtomicUsize,
    cancel: &'a AtomicBool,
    watch: &'a Watch,
    without: &'a LeftOut,
    /// Treat a folder with this name as one that nobody may open.
    #[cfg(test)]
    shut: Option<&'static str>,
}

/// What the map keeps from one folder.
#[derive(Default)]
struct Mapped {
    /// `None` when the contents are counted with the folder above.
    path: Option<String>,
    /// The files directly in this folder.
    bytes: u64,
    files: u64,
    largest: Vec<BigFile>,
    /// The files with several names, and where they are in `largest`.
    linked: Vec<(usize, (u64, u64))>,
    said: Vec<Said>,
    /// This account can't open the folder. An administrator can.
    closed: Option<closed::Folder>,
}

/// A path as it is shown, if it has signs that no text can have.
fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Mapped {
    fn gap(&mut self, path: &Path, gap: Gap, kind: u8, os_error: Option<i32>) {
        self.said.push(Said::Gap {
            path: text(path),
            gap: gap as u8,
            kind,
            os_error,
        });
    }

    fn away(&mut self, path: &Path, place: Elsewhere) {
        self.said.push(match place {
            Elsewhere::Mount(_) => Said::Drive(text(path)),
            Elsewhere::Snapshot => Said::Snapshot(text(path)),
        });
    }

    /// A name that can't be represented has no row of its own.
    fn truncate(&mut self) {
        if !matches!(self.said.last(), Some(Said::Nameless)) {
            self.said.push(Said::Nameless);
        }
    }
}

/// Puts a map together from its folders, each one before what is inside it.
#[derive(Default)]
struct Assembly {
    map: SpaceMap,
    notes: Notes,
    /// The row that each open folder is counted in.
    rows: Vec<usize>,
    /// Files that have several names, and were counted under one of them.
    counted: HashSet<(u64, u64)>,
    whole_drive: bool,
}

/// Why a name of a file has no size of its own.
pub(crate) const LINKED: &str = "Another name for a file that is counted already.";
/// A system can have hundreds of thousands of them.
const LINKS_LISTED: u64 = 10_000;

impl Assembly {
    /// A file counts once, under the first of its names.
    fn count_once(&mut self, part: &mut Mapped) {
        let mut again = Vec::new();
        for (index, id) in std::mem::take(&mut part.linked) {
            if !self.counted.insert(id) {
                again.push(index);
            }
        }
        for index in again.into_iter().rev() {
            let file = part.largest.remove(index);
            part.bytes -= file.bytes;
            part.files -= 1;
            self.map.coverage.links += 1;
            if self.map.coverage.links <= LINKS_LISTED {
                self.notes.info(Path::new(&file.path), "Link", LINKED);
            }
        }
    }

    fn enter(&mut self, mut part: Mapped) {
        self.count_once(&mut part);
        let map = &mut self.map;
        let row = if let Some(path) = part.path {
            if self.rows.is_empty() {
                map.root = path.clone();
            }
            map.folders.push(Folder {
                path,
                bytes: part.bytes,
                files: part.files,
                ..Folder::default()
            });
            map.folders.len() - 1
        } else {
            let row = self.rows.last().copied().unwrap_or(0);
            if let Some(folder) = map.folders.get_mut(row) {
                folder.bytes = folder.bytes.saturating_add(part.bytes);
                folder.files += part.files;
                folder.grouped_bytes = folder.grouped_bytes.saturating_add(part.bytes);
                folder.grouped_files += part.files;
            }
            row
        };
        if self.whole_drive {
            for file in &part.largest {
                map.record_system_file(&file.path, file.bytes);
            }
        }
        map.largest.extend(part.largest);
        self.rows.push(row);
        for said in part.said {
            self.hear(said);
        }
    }

    fn hear(&mut self, said: Said) {
        let (map, notes) = (&mut self.map, &mut self.notes);
        let (path, kind, reason) = match said {
            Said::Gap {
                path,
                gap,
                kind,
                os_error,
            } => {
                let gap = Gap::decode(gap).unwrap_or(Gap::Other);
                return map.gap(notes, Path::new(&path), gap, kind, os_error);
            }
            Said::Nameless => {
                map.truncated = true;
                return;
            }
            Said::Drive(path) => {
                map.coverage.metadata += 1;
                (path, "Drive", OTHER_DRIVE)
            }
            Said::Snapshot(path) => {
                map.coverage.metadata += 1;
                (path, "Snapshot", SNAPSHOT)
            }
            Said::Excluded(path) => {
                map.coverage.excluded.push(path.clone());
                (path, "Folder", EXCLUDED)
            }
            Said::Grouped(path) => {
                map.coverage.compacted += 1;
                map.truncated = true;
                let reason = "Folder included in its parent’s totals.";
                (path, "Folder", reason)
            }
        };
        notes.info(Path::new(&path), kind, reason);
    }

    fn leave(&mut self) {
        if let Some(row) = self.rows.pop()
            && let Some(&above) = self.rows.last()
            && above != row
        {
            let folders = &mut self.map.folders;
            let (bytes, files) = (folders[row].bytes, folders[row].files);
            let above = &mut folders[above];
            above.bytes = above.bytes.saturating_add(bytes);
            above.files = above.files.saturating_add(files);
        }
    }
}

impl<'a> Mapper<'a> {
    fn new(
        roots: &'a [Root],
        extent: &'a Extent,
        cancel: &'a AtomicBool,
        watch: &'a Watch,
        without: &'a LeftOut,
    ) -> Self {
        Self {
            roots,
            extent,
            retries: AtomicUsize::new(144),
            cancel,
            watch,
            without,
            #[cfg(test)]
            shut: None,
        }
    }

    // Reopen only transiently busy locations and keep the original identity
    // requirement on every attempt. A failed attempt has no rows to double count.
    fn open_folder(&self, open: impl Fn() -> io::Result<Frame>) -> io::Result<Frame> {
        for ms in [8, 24, 64, 0] {
            cancelled(self.cancel)?;
            match open() {
                Err(e)
                    if ms != 0
                        && Gap::from_io(&e) == Gap::Busy
                        && self
                            .retries
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                                left.checked_sub(1)
                            })
                            .is_ok() =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                result => return result,
            }
        }
        unreachable!()
    }
}

impl Survey for Mapper<'_> {
    type Tree = ();
    /// Whether the folder above is counted with the one above it.
    type Place = bool;
    type Found = Mapped;
    type Output = io::Result<Parts<Mapped>>;

    fn begin(&self, tree: usize) -> Begin<Self> {
        let (path, number) = &self.roots[tree];
        let open = || {
            let root = Frame::open(path)?;
            if number.is_some_and(|number| number != root.guard.number()) {
                return Err(changed_directory());
            }
            Ok(root)
        };
        match self.open_folder(open) {
            Ok(root) => Begin::Walk {
                tree: (),
                root,
                place: false,
                found: Mapped {
                    path: path.to_str().map(str::to_owned),
                    ..Mapped::default()
                },
            },
            Err(e) => Begin::Done(Err(e)),
        }
    }

    fn open(&self, _: &(), folder: &Inside<'_>, grouped: &bool) -> Opened<Mapped> {
        let mut found = Mapped::default();
        let path = folder.path;
        let open = || {
            #[cfg(test)]
            if self.shut.is_some_and(|name| path.ends_with(name)) {
                return Err(io::Error::from_raw_os_error(libc::EACCES));
            }
            folder.open()
        };
        match self.open_folder(open) {
            Ok(frame) => {
                // Unrepresentable names still contribute their subtree totals.
                // Never collapse a representable folder to fit a report budget.
                match path.to_str() {
                    Some(text) if !grouped => found.path = Some(text.to_owned()),
                    // Count it with the one above.
                    _ => found.said.push(Said::Grouped(text(path))),
                }
                Opened::Folder(frame, found)
            }
            Err(e) if cancelled(self.cancel).is_err() => Opened::Lost(e),
            Err(e) => {
                let gap = Gap::from_io(&e);
                match path.to_str() {
                    Some(text) if gap == Gap::Denied && !grouped => {
                        found.closed = Some(closed::Folder {
                            path: text.to_owned(),
                            number: folder.number,
                        });
                    }
                    _ => found.gap(path, gap, FOLDER, e.raw_os_error()),
                }
                Opened::Skip(Some(found))
            }
        }
    }

    fn list(
        &self,
        _: &(),
        folder: &mut OpenFolder<'_, Self>,
        grouped: &bool,
        found: &mut Mapped,
    ) -> io::Result<()> {
        let result = self.entries(folder, *grouped, found);
        self.watch.add(found.bytes);
        result
    }

    fn files(&self, _: &(), _: Vec<Entry>) -> io::Result<Mapped> {
        unreachable!("the map never opens a file")
    }

    fn finish(&self, _: usize, _: &(), found: io::Result<Parts<Mapped>>) -> Self::Output {
        found
    }
}

impl Mapper<'_> {
    /// Go through what is in an open folder.
    fn entries(
        &self,
        folder: &mut OpenFolder<'_, Self>,
        grouped: bool,
        found: &mut Mapped,
    ) -> io::Result<()> {
        let grouped = grouped || folder.path().to_str().is_none();
        // The files of a system that stands in front of its drive are on that
        // drive in another place, and count there.
        let front = self.extent.front == Some(folder.mount());
        loop {
            folder.go_on()?;
            let record = match folder.next_record() {
                Ok(Some(record)) => record,
                Ok(None) => return Ok(()),
                Err(e) if folder.first() => return Err(e),
                Err(e) => {
                    // Never restart a partially consumed cursor and count files twice.
                    found.gap(folder.path(), Gap::from_io(&e), FOLDER, e.raw_os_error());
                    return Ok(());
                }
            };
            match record {
                Record::Failed(path, error) => {
                    found.gap(&path, Gap::from_io(&error), ENTRY, error.raw_os_error());
                }
                Record::Away(path, Elsewhere::Mount(mount), number)
                    if self.extent.mounts.get(&mount) == Some(&path) =>
                {
                    self.enter(folder, path, number, grouped, found);
                }
                Record::Away(path, place, _) => found.away(&path, place),
                Record::Entry(Entry::Skipped) => {
                    found.gap(folder.path(), Gap::Other, FOLDER, None);
                }
                Record::Entry(Entry::Link(_) | Entry::Special(_)) => {}
                Record::Entry(Entry::Directory(path, number)) => {
                    let elsewhere =
                        front || self.extent.elsewhere.contains(&(folder.drive(), number));
                    if elsewhere {
                        found.away(&path, Elsewhere::Mount(0));
                    } else {
                        self.enter(folder, path, number, grouped, found);
                    }
                }
                Record::Entry(Entry::File(_)) if front => {}
                Record::Entry(Entry::File(file)) => {
                    found.bytes = found.bytes.saturating_add(file.bytes);
                    found.files += 1;
                    let (id, names) = (file.id, file.names);
                    if let Some(file) = measured_file(file) {
                        if names > 1 {
                            found.linked.push((found.largest.len(), id));
                        }
                        found.largest.push(file);
                    } else {
                        // The file remains part of the measured totals.
                        found.truncate();
                    }
                }
            }
        }
    }

    fn enter(
        &self,
        folder: &mut OpenFolder<'_, Self>,
        path: PathBuf,
        number: u64,
        grouped: bool,
        found: &mut Mapped,
    ) {
        if self.without.is(&path) {
            found.said.push(Said::Excluded(text(&path)));
        } else {
            folder.enter(path, number, grouped);
        }
    }
}

/// Has the folders that this account can't open read by somebody who can. For
/// each of them, what was found in it comes back, or nothing.
type Ask<'a> = &'a dyn Fn(closed::Closed, &Watch) -> Vec<Option<Vec<closed::Passed>>>;

/// Put the parts of a map together, with those that somebody else has read.
fn assemble(
    parts: Parts<Mapped>,
    mut others: Vec<Option<Vec<closed::Passed>>>,
    whole_drive: bool,
) -> Assembly {
    let mut whole = Assembly {
        whole_drive,
        ..Default::default()
    };
    let (mut folders, mut files) = (0, 0);
    for part in parts.iter() {
        folders += usize::from(part.path.is_some());
        files += part.largest.len();
    }
    whole.map.folders.reserve(folders);
    whole.map.largest.reserve(files);
    others.reverse();
    parts.each(|step| match step {
        Step::Enter(mut part) => match part.closed.take() {
            Some(folder) => match others.pop().flatten().and_then(closed::steps) {
                Some(steps) => {
                    for step in steps {
                        match step {
                            Step::Enter(part) => whole.enter(part),
                            Step::Leave => whole.leave(),
                        }
                    }
                }
                None => {
                    let path = Path::new(&folder.path);
                    part.gap(path, Gap::Denied, FOLDER, Some(libc::EACCES));
                    whole.enter(part);
                }
            },
            None => whole.enter(part),
        },
        Step::Leave => whole.leave(),
    });
    whole
}

/// Read only what Linux says about the files, and never the files. Each counts
/// with what it takes up on the drive, and once if it has several names. The
/// folders in `without` are left out, unless `root` itself is one.
pub(crate) fn scan_watched(
    root: &Path,
    cancel: &AtomicBool,
    watch: &Watch,
    without: &LeftOut,
) -> io::Result<(SpaceMap, Vec<MapNote>)> {
    let ask = |closed: closed::Closed, watch: &Watch| {
        crate::Core::administrator::folders(closed, cancel, |more| watch.add(more))
    };
    scan_with(root, cancel, watch, without, &ask, |_| {})
}

fn scan_with(
    root: &Path,
    cancel: &AtomicBool,
    watch: &Watch,
    without: &LeftOut,
    ask: Ask<'_>,
    change: impl FnOnce(&mut Mapper<'_>),
) -> io::Result<(SpaceMap, Vec<MapNote>)> {
    cancelled(cancel)?;
    let ancestors = hold_directories(root)?;
    if root.to_str().is_none() {
        return Err(invalid_directory());
    }
    let whole_drive = crate::Core::platform::local_capacity_drive(root);
    let extent = if whole_drive {
        drives::extent(root)
    } else {
        Extent::default()
    };
    let roots = [(root.to_owned(), None)];
    let mut mapper = Mapper::new(&roots, &extent, cancel, watch, without);
    change(&mut mapper);
    // Nobody knows how many folders there are, but the files that have been
    // measured take up about that part of the drive's used space.
    let used = || drives::used_space(root).ok().filter(|_| whole_drive);
    watch.begin(used().unwrap_or(0));
    let mut lanes = Lanes::default();
    let lane = lanes.drive(root);
    let output = walk::walk(&mapper, Plan::new(lanes.media), &[lane], cancel, |next| {
        next()
    });
    cancelled(cancel)?;
    let parts = output.ok_or_else(|| io::Error::from(io::ErrorKind::Interrupted))??;
    let folders: Vec<_> = parts.in_order(|part| part.closed.clone());
    let others = if folders.is_empty() {
        Vec::new()
    } else {
        let closed = closed::Closed {
            drive: whole_drive.then(|| text(root)),
            folders,
            without: without.folders().iter().map(|path| text(path)).collect(),
        };
        ask(closed, watch)
    };
    cancelled(cancel)?;
    watch.finish();
    let Assembly { mut map, notes, .. } = assemble(parts, others, whole_drive);
    revalidate_directories(&ancestors)?;
    map.bytes = map.folders[0].bytes;
    map.files = map.folders[0].files;
    map.used_bytes = used();
    sort_files(&mut map.system_files);
    cancelled(cancel)?;
    sort_files(&mut map.largest);
    cancelled(cancel)?;
    let live = notes.finish(&mut map);
    Ok((map, live))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    static ID: AtomicU64 = AtomicU64::new(0);

    /// What a small file takes up, on every usual drive.
    const BLOCK: u64 = 4096;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = crate::Core::tests_folder().join(format!(
                "spaceclarity-map-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn system_files_require_the_drive_root_and_an_exact_name() {
        for name in ["pagefile.sys", "HIBERFIL.SYS", "SwapFile.Sys"] {
            assert!(system_file(r"C:\", &format!("c:/{name}")));
            assert!(system_file(r"\\?\D:\", &format!(r"\\?\D:\{name}")));
        }
        for path in [
            r"D:\pagefile.sys",
            r"C:\folder\pagefile.sys",
            r"C:\..\pagefile.sys",
            r"C:\pagefile.sys.bak",
            r"C:\pagefile.sys:data",
            r"C:\pagefile.sys\",
            r"C:pagefile.sys",
            r"\\host\share\hiberfil.sys",
            r"C:\other.sys",
            "C:\u{202E}pagefile.sys",
        ] {
            assert!(!system_file(r"C:\", path), "{path}");
        }
        assert!(!system_file(r"C:\folder", r"C:\folder\swapfile.sys"));
        for name in ["/swapfile", "/swap.img", "/swap/swapfile"] {
            assert!(system_file("/", name), "{name}");
        }
        for path in [
            "/Swapfile",
            "/home/swapfile",
            "/swapfile/x",
            "swapfile",
            "/pagefile.sys",
        ] {
            assert!(!system_file("/", path), "{path}");
        }
        assert!(!system_file("/mnt/data", "/mnt/data/swapfile"));
        let t = Fixture::new();
        fs::write(t.0.join("swapfile"), [0; 17]).unwrap();
        let m = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert_eq!((m.files, m.bytes), (1, BLOCK));
        assert!(m.used_bytes.is_none() && m.system_files.is_empty());
    }

    #[test]
    fn folders_that_settings_leaves_out_are_counted_but_not_read() {
        let t = Fixture::new();
        for folder in ["a/kept", "a/out/deeper", "b/out"] {
            fs::create_dir_all(t.0.join(folder)).unwrap();
            fs::write(t.0.join(folder).join("file"), [0; 100]).unwrap();
        }
        let without = |folders: &[&str]| {
            let folders = folders.iter().map(|folder| t.0.join(folder)).collect();
            let (stop, watch) = (AtomicBool::new(false), Watch::default());
            scan_watched(&t.0, &stop, &watch, &LeftOut::of(folders)).unwrap()
        };
        let (map, notes) = without(&["a/out", "A/kept"]);
        let excluded = map.coverage.excluded.len();
        assert_eq!(
            (map.files, map.bytes, map.skipped, excluded),
            (2, 2 * BLOCK, 0, 1)
        );
        assert!(map.folders.iter().all(|f| !f.path.contains("deeper")));
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].reason, EXCLUDED);
        assert_eq!(Path::new(&notes[0].path), t.0.join("a/out"));
        // A saved map knows them as well.
        let saved = map.saved_notes();
        assert_eq!(
            (saved[0].path.as_str(), saved[0].reason),
            (notes[0].path.as_str(), EXCLUDED)
        );
        // A folder that was chosen for the map is always read.
        let (map, _) = without(&["", "a"]);
        assert_eq!((map.files, map.coverage.excluded.len()), (1, 1));
        let (map, notes) = without(&[]);
        assert_eq!((map.files, map.coverage.excluded.len()), (3, 0));
        assert!(notes.is_empty() && map.saved_notes().is_empty());
    }

    #[test]
    fn drive_summary_round_trips_without_inflating_totals_or_requiring_a_top_file() {
        let t = Fixture::new();
        let out = t.0.join("drive-summary.axn2");
        let mut map = SpaceMap {
            root: r"C:\".into(),
            used_bytes: Some(2_013),
            bytes: 2_000,
            files: 44,
            largest: (0..40)
                .map(|i| BigFile {
                    path: format!(r"C:\Users\test{i}"),
                    bytes: 45,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        map.record_system_file(r"C:\pagefile.sys", 19);
        map.record_system_file(r"c:/PAGEFILE.SYS", 19);
        map.record_system_file(r"C:\swapfile.sys", 2);
        map.record_system_file(r"C:\hiberfil.sys", 5);
        map.record_system_file(r"C:\Users\pagefile.sys", 99);
        assert_eq!(map.system_files.len(), 3);
        assert_eq!((map.files, map.bytes), (44, 2_000));
        assert_eq!(map.largest.len(), 40);
        assert!(map.valid_drive_summary());
        let report = crate::Core::storage::Report::new(&[], Some(map.clone()));
        crate::Core::storage::write_report(&out, &report).unwrap();
        assert_eq!(crate::Core::storage::read_report(&out).unwrap(), report);
        let empty = SpaceMap {
            root: map.root.clone(),
            ..Default::default()
        };
        let report = crate::Core::storage::Report::new(&[], Some(empty));
        crate::Core::storage::write_report(&out, &report).unwrap();
        let text = fs::read_to_string(&out).unwrap();
        assert!(text.contains("system_files: []") && text.contains("used_bytes: null"));
        assert_eq!(crate::Core::storage::read_report(&out).unwrap(), report);
        for bad in [r"C:\PAGEFILE.SYS", r"C:\secret.txt", r"D:\swapfile.sys"] {
            map.system_files[1].path = bad.to_owned();
            assert!(!map.valid_drive_summary());
        }
        map.system_files[1].path = r"C:\swapfile.sys".to_owned();
        map.system_files[1].bytes = u64::MAX;
        assert!(!map.valid_drive_summary());
        map.system_files.clear();
        map.root = r"C:\Users".to_owned();
        assert!(!map.valid_drive_summary());
        // On Linux, a drive can be in any folder.
        map.root = "/mnt/data".to_owned();
        assert!(map.valid_drive_summary());
        map.root = "/".to_owned();
        map.record_system_file("/swapfile", 19);
        map.record_system_file("/home/swapfile", 99);
        assert_eq!(map.system_files.len(), 1);
        assert!(map.valid_drive_summary());
    }

    #[test]
    fn direct_details_show_every_immediate_file_in_descending_order() {
        let t = Fixture::new();
        let child = t.0.join("nested");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("hidden"), [0; 100]).unwrap();
        for (name, blocks) in [("z", 1), ("a", 1), ("b", 2), ("c", 0)] {
            fs::write(t.0.join(name), vec![0; blocks * BLOCK as usize]).unwrap();
        }
        let stop = AtomicBool::new(false);
        let (all, skipped) = direct_files(&t.0, &stop).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(all.len(), 4);
        for (row, (name, blocks)) in all.iter().zip([("b", 2), ("a", 1), ("z", 1), ("c", 0)]) {
            assert_eq!(Path::new(&row.path), t.0.join(name));
            assert_eq!(row.bytes, blocks * BLOCK);
            assert_eq!(
                row.owner.account(),
                Some(crate::Core::platform::owner::own_account())
            );
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            direct_files(&t.0, &stop).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn direct_details_exclude_references_and_reject_a_linked_ancestor() {
        let t = Fixture::new();
        let child = t.0.join("actual");
        fs::create_dir_all(child.join("sub")).unwrap();
        fs::write(child.join("sub/hidden"), b"inside").unwrap();
        let alias = t.0.join("alias");
        std::os::unix::fs::symlink(&child, &alias).unwrap();
        std::os::unix::fs::symlink(child.join("sub/hidden"), t.0.join("link")).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(direct_files(&t.0, &stop).unwrap(), (vec![], 0));
        assert!(direct_files(&alias.join("sub"), &stop).is_err());
    }

    #[test]
    fn the_share_that_is_done_only_grows_and_ends_with_the_scan() {
        let watch = Watch::default();
        assert_eq!(watch.share(), Some(0.0));
        watch.begin(0);
        assert_eq!(watch.share(), None);
        watch.begin(400);
        for (more, share) in [(0, 0.0), (100, 0.25), (200, 0.75), (900, 0.99)] {
            watch.add(more);
            assert_eq!(watch.share(), Some(share));
        }
        let t = Fixture::new();
        fs::write(t.0.join("file"), b"abcd").unwrap();
        scan_watched(&t.0, &AtomicBool::new(false), &watch, &LeftOut::default()).unwrap();
        assert_eq!(watch.share(), Some(1.0));
    }

    /// Somebody who can open everything, behind the same messages.
    fn someone(closed: closed::Closed, watch: &Watch) -> Vec<Option<Vec<closed::Passed>>> {
        let sent = serde_axon::to_string(&closed).unwrap();
        let closed: closed::Closed = serde_axon::from_str(&sent).unwrap();
        let mut found: Vec<_> = closed.folders.iter().map(|_| None).collect();
        closed::read(closed, &AtomicBool::new(false), watch, |at, some| {
            let sent = serde_axon::to_string(&some).unwrap();
            let some: Vec<closed::Passed> = serde_axon::from_str(&sent).unwrap();
            found[at].get_or_insert_with(Vec::new).extend(some);
            Ok(())
        })
        .unwrap();
        found
    }

    #[test]
    fn folders_that_somebody_else_reads_are_an_ordinary_part_of_the_map() {
        use std::os::unix::ffi::OsStrExt;
        let fixture = Fixture::new();
        let root = &fixture.0;
        for folder in ["a/shut/deep/er", "a/shut/b", "a/z", "b/shut", "left/out"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let write = |path: &str, blocks: usize| {
            fs::write(root.join(path), vec![7; blocks * BLOCK as usize]).unwrap();
        };
        write("a/first", 3);
        write("a/shut/one \"two\"", 5);
        write("a/shut/deep/er/long", 9);
        write("a/shut/b/c", 2);
        write("a/z/last", 1);
        write("b/shut/here", 4);
        write("left/out/no", 6);
        // One of its names is where nobody else can look.
        fs::hard_link(root.join("a/first"), root.join("a/shut/b/again")).unwrap();
        fs::hard_link(root.join("a/shut/b/c"), root.join("a/z/c")).unwrap();
        std::os::unix::fs::symlink("/", root.join("a/shut/link")).unwrap();
        let odd = std::ffi::OsStr::from_bytes(b"a/shut/\xff");
        fs::create_dir(root.join(odd)).unwrap();
        fs::write(root.join(odd).join("inside"), vec![1; BLOCK as usize]).unwrap();
        for i in 0..90 {
            write(&format!("a/shut/deep/{i}"), 1);
        }
        let stop = AtomicBool::new(false);
        let without = LeftOut::of(vec![root.join("a/shut/b/left"), root.join("left/out")]);
        fs::create_dir(root.join("a/shut/b/left")).unwrap();
        let scan = |ask: Ask<'_>, shut| {
            let watch = Watch::default();
            let change = |mapper: &mut Mapper<'_>| mapper.shut = shut;
            let (map, notes) = scan_with(root, &stop, &watch, &without, ask, change).unwrap();
            assert_eq!(watch.share(), Some(1.));
            let notes: Vec<_> = notes
                .into_iter()
                .map(|n| (n.path, n.reason, n.kind))
                .collect();
            (map, notes)
        };
        let nobody =
            |_: closed::Closed, _: &Watch| -> Vec<Option<Vec<closed::Passed>>> { Vec::new() };
        for threads in [1, 4] {
            threads::with_threads(threads, || {
                let all = scan(&nobody, None);
                assert_eq!((all.0.skipped, all.0.coverage.links), (0, 2));
                assert_eq!(all.0.coverage.excluded.len(), 2);
                assert_eq!(all.0.coverage.compacted, 1);
                let both = scan(&someone, Some("shut"));
                assert_eq!(both, all);
                let rows = |map: &SpaceMap| -> Vec<_> {
                    map.largest.iter().map(|f| (f.changed, f.owner)).collect()
                };
                assert_eq!(rows(&both.0), rows(&all.0));
                // Without that, both are gaps.
                let (map, notes) = scan(&nobody, Some("shut"));
                assert_eq!((map.skipped, map.coverage.denied), (2, 2));
                assert!(map.bytes < all.0.bytes);
                let denied = notes.iter().filter(|note| note.1 == Gap::Denied.reason());
                assert_eq!(denied.count(), 2);
            });
        }
        // One of them was replaced before somebody else looked.
        let replaced = |mut closed: closed::Closed, watch: &Watch| {
            closed.folders[0].number ^= 1;
            someone(closed, watch)
        };
        let (map, _) = scan(&replaced, Some("shut"));
        assert_eq!((map.skipped, map.coverage.denied), (1, 1));
    }

    #[test]
    fn what_somebody_else_says_has_to_make_sense() {
        let passed = |text: &str| -> Vec<closed::Passed> { serde_axon::from_str(text).unwrap() };
        let part = |left: u32, more: &str| {
            format!(
                "{{left:{left} path:\"/a\" bytes:0 files:0 {more} owners:[] linked:[] said:[]}}"
            )
        };
        let empty = "names:[] sizes:[] days:[]";
        let steps = |parts: &[String]| closed::steps(passed(&format!("[{}]", parts.join(" "))));
        assert_eq!(steps(&[part(0, empty)]).unwrap().len(), 1);
        assert_eq!(steps(&[part(0, empty), part(0, empty)]).unwrap().len(), 3);
        let three = [part(0, empty), part(0, empty), part(1, empty)];
        assert_eq!(steps(&three).unwrap().len(), 5);
        for wrong in [
            vec![],
            vec![part(1, empty)],
            vec![part(0, empty), part(1, empty)],
            vec![part(0, "names:[\"x\"] sizes:[1] days:[1]")],
        ] {
            assert!(steps(&wrong).is_none(), "{wrong:?}");
        }
    }

    #[test]
    fn links_are_never_followed_and_take_up_nothing() {
        let t = Fixture::new();
        fs::write(t.0.join("measured"), b"abcd").unwrap();
        for i in 0..400 {
            std::os::unix::fs::symlink(&t.0, t.0.join(format!("link-{i}"))).unwrap();
        }
        let (stop, watch) = (AtomicBool::new(false), Watch::default());
        let (map, notes) = scan_watched(&t.0, &stop, &watch, &LeftOut::default()).unwrap();
        assert_eq!((map.bytes, map.files, map.skipped), (BLOCK, 1, 0));
        assert!(notes.is_empty() && map.folders.len() == 1);
    }

    #[test]
    fn a_file_with_several_names_counts_once_under_the_first() {
        let t = Fixture::new();
        for folder in ["a", "b", "c"] {
            fs::create_dir(t.0.join(folder)).unwrap();
        }
        fs::write(t.0.join("a/file"), [1; 10_000]).unwrap();
        fs::write(t.0.join("b/own"), [1; 100]).unwrap();
        for name in ["a/again", "b/second", "c/third"] {
            fs::hard_link(t.0.join("a/file"), t.0.join(name)).unwrap();
        }
        let (stop, watch) = (AtomicBool::new(false), Watch::default());
        let read = |threads| {
            threads::with_threads(threads, || {
                scan_watched(&t.0, &stop, &watch, &LeftOut::default()).unwrap()
            })
        };
        let (map, notes) = read(1);
        assert_eq!((map.files, map.bytes), (2, 4 * BLOCK));
        assert_eq!((map.coverage.links, map.skipped), (3, 0));
        assert_eq!(map.largest.len(), 2);
        let sum: u64 = map.folders[1..].iter().map(|folder| folder.bytes).sum();
        assert_eq!(sum, map.bytes);
        assert_eq!(notes.len(), 3);
        assert!(
            notes
                .iter()
                .all(|note| note.reason == LINKED && note.category == 0)
        );
        for threads in [2, 8] {
            assert_eq!(read(threads).0, map);
        }
    }

    #[test]
    fn read_failures_precede_metadata_without_losing_any_diagnostic_rows() {
        let mut notes = Notes::default();
        let mut map = SpaceMap::default();
        for _ in 0..4104 {
            notes.info(Path::new("archive"), "Drive", OTHER_DRIVE);
        }
        for cause in [
            Gap::Denied,
            Gap::Busy,
            Gap::Changed,
            Gap::Cloud,
            Gap::Device,
            Gap::Other,
            Gap::Unreadable,
        ] {
            map.gap(&mut notes, Path::new("a\nb"), cause, FOLDER, None);
        }
        let rows = notes.finish(&mut map);
        assert_eq!(rows.len(), 4104 + 7);
        assert_eq!(map.skipped, 7);
        let c = map.coverage;
        assert_eq!(
            (c.denied, c.busy, c.changed, c.cloud, c.other),
            (1, 1, 1, 1, 3)
        );
        assert!(
            rows[..7]
                .iter()
                .all(|n| !n.path.contains('\n') && n.path.starts_with('a'))
        );
        assert!(rows[0].reason.contains("no access"));
    }

    #[test]
    fn unreadable_paths_and_codes_survive_axn2_without_informational_notes() {
        let t = Fixture::new();
        let mut map = SpaceMap::default();
        let mut notes = Notes::default();
        notes.info(Path::new("link-only"), "Link", LINKED);
        map.gap(
            &mut notes,
            Path::new(r"C:\Protected"),
            Gap::Denied,
            FOLDER,
            Some(5),
        );
        map.gap(
            &mut notes,
            Path::new(r"C:\Work\active"),
            Gap::Busy,
            FOLDER,
            Some(32),
        );
        map.gap(
            &mut notes,
            Path::new(r"C:\Work\bad.dat"),
            Gap::Unreadable,
            FILE,
            None,
        );
        let live = notes.finish(&mut map);
        assert_eq!(live.len(), 4);
        assert_eq!(live[3].category, 0);
        let out = t.0.join("read-errors.axn2");
        let report = crate::Core::storage::Report::new(&[], Some(map));
        crate::Core::storage::write_report(&out, &report).unwrap();
        let text = fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("axondoc"));
        assert!(!text.contains("link-only") && !text.contains("no access"));
        let opened = crate::Core::storage::read_report(&out).unwrap();
        assert_eq!(opened, report);
        let rows = opened.space_map.unwrap().saved_notes();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (
                rows[0].path.as_str(),
                rows[0].category,
                rows[0].kind,
                rows[0].os_error
            ),
            (r"C:\Protected", 2, "Folder", Some(5))
        );
        assert_eq!((rows[1].category, rows[1].os_error), (3, Some(32)));
        assert_eq!(
            (rows[2].category, rows[2].kind, rows[2].os_error),
            (6, "File", None)
        );
        assert_eq!(rows[2].reason, Gap::Unreadable.reason());
        assert!(
            crate::Core::storage::sample_report()
                .unwrap()
                .space_map
                .unwrap()
                .saved_notes()
                .is_empty()
        );
    }

    #[test]
    fn all_issues_reopen_without_trusting_imported_diagnostic_text() {
        let mut map = SpaceMap::default();
        let mut notes = Notes::default();
        let path = r"C:\One";
        map.gap(&mut notes, Path::new(path), Gap::Denied, FOLDER, Some(5));
        map.gap(&mut notes, Path::new(r"C:\Two"), Gap::Changed, FOLDER, None);
        assert_eq!(notes.finish(&mut map).len(), 2);
        assert_eq!(map.skipped, 2);
        assert_eq!(map.saved_notes().len(), 2);
        map.unreadable[0].path = "C:\\file\nspoof\u{202e}name".into();
        assert_eq!(map.saved_notes()[0].path, "C:\\file�spoof�name");
        map.unreadable.push(map.unreadable[0].clone());
        assert_eq!(map.saved_notes().len(), 2);
        map.unreadable.pop();
        map.unreadable[0].cause = 255;
        map.unreadable[1].kind = 255;
        assert!(map.saved_notes().is_empty());
    }

    #[test]
    fn all_child_rows_retain_individual_totals_and_parent_files() {
        let t = Fixture::new();
        for i in 0..12 {
            let sub = t.0.join(i.to_string()).join("sub");
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join("nested"), [0; 7]).unwrap();
            fs::write(sub.parent().unwrap().join("inside"), [0; 5000]).unwrap();
        }
        fs::write(t.0.join("outside"), [0; 9000]).unwrap();
        let stop = AtomicBool::new(false);
        let m = scan(&t.0, &stop).unwrap();
        assert_eq!((m.bytes, m.files, m.skipped), (39 * BLOCK, 25, 0));
        assert_eq!(m.folders.len(), 25);
        assert_eq!(m.coverage.compacted, 0);
        let child_bytes = m.children(&t.0).iter().map(|f| f.bytes).sum::<u64>();
        assert_eq!(child_bytes + 3 * BLOCK, m.bytes);
    }

    #[test]
    fn aggregates_folders_and_orders_biggest_files() {
        let t = Fixture::new();
        let nested = t.0.join("one").join("two");
        fs::create_dir_all(&nested).unwrap();
        for n in 1..=50 {
            fs::write(nested.join(n.to_string()), vec![0u8; n * BLOCK as usize]).unwrap();
        }
        fs::write(t.0.join("root-file"), b"0123456789").unwrap();
        let m = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert_eq!((m.bytes, m.files), (1276 * BLOCK, 51));
        assert_eq!(m.children(&t.0)[0].files, 50);
        assert_eq!(m.children(&t.0.join("one"))[0].bytes, 1275 * BLOCK);
        assert_eq!(m.largest.len(), 51);
        assert_eq!(m.largest[0].bytes, 50 * BLOCK);
        assert_eq!(m.largest.last().unwrap().bytes, BLOCK);
        let report = crate::Core::storage::Report::new(&[], Some(m));
        let out = t.0.join("complete.axn2");
        crate::Core::storage::write_report(&out, &report).unwrap();
        assert_eq!(crate::Core::storage::read_report(&out).unwrap(), report);
    }

    #[test]
    fn non_unicode_folders_keep_their_measured_bytes_separate_from_root_files() {
        use std::os::unix::ffi::OsStrExt;
        let t = Fixture::new();
        let nested =
            t.0.join(std::ffi::OsStr::from_bytes(b"branch-\xff"))
                .join("child");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("large"), [1; 200]).unwrap();
        fs::write(t.0.join("small"), [7; 3]).unwrap();
        let m = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert!(m.truncated);
        assert_eq!(m.skipped, 0);
        assert_eq!(m.coverage.compacted, 2);
        assert_eq!(
            (m.folders[0].grouped_bytes, m.folders[0].grouped_files),
            (BLOCK, 1)
        );
        assert_eq!(m.folders.len(), 1);
        assert_eq!((m.files, m.bytes), (2, 2 * BLOCK));
        assert_eq!(m.folders[0].bytes, m.bytes);
        let report = crate::Core::storage::Report::new(&[], Some(m));
        let out = t.0.join("partial.axn2");
        crate::Core::storage::write_report(&out, &report).unwrap();
        assert_eq!(crate::Core::storage::read_report(&out).unwrap(), report);
    }

    #[test]
    fn every_folder_above_an_unreadable_entry_is_uncertain() {
        let mut map = SpaceMap {
            root: r"C:\Users".into(),
            skipped: 1,
            unreadable: vec![sample_gap(r"C:\Users\Ann\Docs\Private")],
            ..Default::default()
        };
        let gaps = map.gaps();
        for folder in [
            r"C:\Users",
            "c:/Users/",
            r"C:\Users\Ann",
            r"C:\Users\Ann\Docs",
            r"C:\Users\Ann\Docs\Private",
        ] {
            assert!(gaps.contains(folder), "{folder}");
        }
        for folder in [
            r"C:\Users\Ann\Music",
            r"C:\Users\Ann\Docs\Notes",
            r"C:\Users\Ann\Docs\Private2",
            r"C:\Users\Bob",
        ] {
            assert!(!gaps.contains(folder), "{folder}");
        }
        // The saved record shows hidden characters as replacements.
        let name = "C:\\Users\\a\u{202e}b";
        map.unreadable = vec![sample_gap(&safe_display(&format!(r"{name}\c")))];
        assert!(map.gaps().contains(name));
        assert!(!map.gaps().contains(r"C:\Users\ab"));
        // On Unix a backslash is part of a name.
        let unix = SpaceMap {
            root: "/home".into(),
            skipped: 1,
            unreadable: vec![sample_gap("/home/ann/x\\y")],
            ..Default::default()
        };
        let gaps = unix.gaps();
        for folder in ["/home", "/home/ann", "/home/ann/x\\y"] {
            assert!(gaps.contains(folder), "{folder}");
        }
        assert!(!gaps.contains("/home/ann/x"));
        // An earlier report counts its gaps without paths. Only its root is
        // known to be affected.
        map.unreadable.clear();
        assert!(!map.gaps_located());
        let gaps = map.gaps();
        assert!(gaps.contains(r"C:\Users") && !gaps.contains(r"C:\Users\Ann"));
        // A complete map has no uncertain folders.
        map.skipped = 0;
        assert!(map.gaps_located() && !map.gaps().contains(r"C:\Users"));
    }

    #[test]
    fn a_saved_map_retains_more_than_four_thousand_unreadable_paths() {
        let mut map = SpaceMap::default();
        let mut notes = Notes::default();
        for i in 0..4100 {
            map.gap(
                &mut notes,
                Path::new(&format!(r"C:\denied\{i}")),
                Gap::Denied,
                FOLDER,
                Some(5),
            );
        }
        assert_eq!(notes.finish(&mut map).len(), 4100);
        let rows = map.saved_notes();
        assert_eq!(rows.len(), 4100);
        assert_eq!(rows.last().unwrap().path, r"C:\denied\4099");
    }

    #[test]
    fn unrepresentable_paths_still_contribute_their_sizes() {
        use std::os::unix::ffi::OsStrExt;
        let t = Fixture::new();
        fs::write(
            t.0.join(std::ffi::OsStr::from_bytes(b"broken-\xff")),
            [0; 50],
        )
        .unwrap();
        fs::write(t.0.join("small"), [0; 5]).unwrap();
        let map = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert_eq!((map.files, map.bytes, map.skipped), (2, 2 * BLOCK, 0));
        assert_eq!(map.largest.len(), 1);
        assert!(map.largest[0].path.ends_with("small"));
        assert!(map.truncated);
    }

    #[test]
    fn a_hole_in_a_file_takes_up_nothing() {
        use std::os::unix::fs::FileExt;
        let t = Fixture::new();
        let file = fs::File::create(t.0.join("image")).unwrap();
        file.set_len(1 << 34).unwrap();
        file.write_all_at(&[1; 100], 1 << 33).unwrap();
        let m = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert_eq!((m.bytes, m.files), (BLOCK, 1));
        assert!(!m.truncated);
    }

    #[test]
    fn cancellation_returns_no_partial_report() {
        let t = Fixture::new();
        assert_eq!(
            scan(&t.0, &AtomicBool::new(true)).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn excludes_symlinks_and_linked_ancestors() {
        use std::os::unix::fs::symlink;
        let t = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("outside"), b"data").unwrap();
        symlink(&outside.0, t.0.join("linked")).unwrap();
        let result = scan(&t.0, &AtomicBool::new(false)).unwrap();
        assert_eq!((result.bytes, result.files, result.skipped), (0, 0, 0));
        assert!(scan(&t.0.join("linked"), &AtomicBool::new(false)).is_err());
    }
}
