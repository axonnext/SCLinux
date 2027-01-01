//! A failed move to the Trash is never permission to delete. The one exception
//! is a drive that has no Trash, and the user's consent for that item.
use super::*;
use crate::Core::{
    spacemap::walk::{self, Begin, Folder, Inside, Opened, Parts, Survey},
    threads::{Lanes, Plan},
};
use fs_guard::Held;
pub(super) use platform::Verify;
use std::sync::atomic::AtomicUsize;

/// Move a folder to the Trash as one item. `verify` is asked right before.
pub(super) fn move_folder(path: &Path, folder: &Held, verify: Verify) -> io::Result<()> {
    platform::trash::put(path, folder, || verify())
}

/// Move a file to the Trash.
pub(super) fn move_file(path: &Path, file: &Held) -> io::Result<()> {
    platform::trash::put(path, file, || true)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Trashed,
    ConfirmedPermanent,
}

pub(super) fn request(
    cancel: &AtomicBool,
    attempt: impl FnOnce() -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> io::Result<Destination> {
    if stopped(cancel) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    match attempt() {
        Ok(()) => Ok(Destination::Trashed),
        Err(error) => {
            if !platform::has_no_trash(&error) || stopped(cancel) || !ask(&error) {
                return Err(error);
            }
            if stopped(cancel) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(Destination::ConfirmedPermanent)
        }
    }
}

/// Why an item that somebody chose is still there.
pub(super) fn failure(error: &io::Error, cancel: &AtomicBool) -> Explanation {
    if stopped(cancel) {
        CANCELLED
    } else if platform::has_no_trash(error) {
        (
            "The item couldn’t be moved to the Trash.",
            "Nothing was deleted. Scan again to review your options.",
        )
    } else {
        file_failure(error)
    }
}

/// Both attempts open the file by themselves. It may be replaced while the
/// question about deleting it is visible.
pub(super) fn download(
    rule: &Rule,
    entry: &Entry,
    cancel: &AtomicBool,
    attempt: impl FnOnce() -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> io::Result<Destination> {
    let covered = match rule.action {
        Action::OwnFiles => catalog::accepts_custom(rule, &entry.path),
        action => action.is_download() && rule.path == entry.path,
    };
    if !covered || entry.stamp.directory {
        return Err(changed());
    }
    let destination = request(cancel, attempt, ask)?;
    if destination == Destination::ConfirmedPermanent {
        inspect_live(rule, entry, false, false)?;
    }
    Ok(destination)
}

/// Compares a folder with its review. Each file is also checked for programs
/// that have it open.
struct Recheck<'a> {
    path: &'a Path,
    mode: Walk<'a>,
    reviewed: HashMap<&'a Path, &'a Stamp>,
    same: AtomicUsize,
    cancel: &'a AtomicBool,
}

impl Recheck<'_> {
    fn same(&self, path: &Path, stamp: &Stamp) -> bool {
        let same = self.reviewed.get(path) == Some(&stamp)
            && take(path).is_ok_and(|held| held.stamp() == stamp);
        self.same.fetch_add(usize::from(same), Ordering::Relaxed);
        same
    }
}

impl Survey for Recheck<'_> {
    type Tree = ();
    type Place = ();
    type Found = ();
    type Output = bool;

    fn begin(&self, _: usize) -> Begin<Self> {
        match Frame::open(self.path) {
            Ok(root) => Begin::Walk {
                tree: (),
                root,
                place: (),
                found: (),
            },
            Err(_) => Begin::Done(false),
        }
    }

    fn open(&self, _: &(), folder: &Inside<'_>, _: &()) -> Opened<()> {
        match self.mode.folder(folder, None) {
            Some((frame, stamp)) if self.same(folder.path, &stamp) => Opened::Folder(frame, ()),
            _ => Opened::Lost(changed()),
        }
    }

    fn list(&self, _: &(), folder: &mut Folder<'_, Self>, _: &(), _: &mut ()) -> io::Result<()> {
        loop {
            folder.go_on()?;
            match folder.next()? {
                None => return Ok(()),
                Some(ScanEntry::Skipped) => return Err(changed()),
                Some(ScanEntry::Directory(path, number)) => folder.enter(path, number, ()),
                Some(file) => folder.check(file),
            }
        }
    }

    fn files(&self, _: &(), files: Vec<ScanEntry>) -> io::Result<()> {
        for file in files {
            let listed = self.mode.file(&file, None);
            let same = listed.is_some_and(|(path, stamp)| self.same(path, &stamp));
            if stopped(self.cancel) || !same {
                return Err(changed());
            }
        }
        Ok(())
    }

    fn finish(&self, _: usize, _: &(), found: io::Result<Parts<()>>) -> bool {
        found.is_ok() && self.same.load(Ordering::Relaxed) == self.reviewed.len()
    }
}

fn unchanged(review: &Review, cancel: &AtomicBool) -> bool {
    let Review::Files {
        reviewed,
        protected,
        root,
        entries,
        dirs,
        ..
    } = review
    else {
        return false;
    };
    let contents = Contents {
        path: &reviewed.path,
        root,
        files: entries,
        folders: dirs,
        mode: Walk::Leftover(protected, reviewed.min_age_days),
    };
    reviewed.leftover_target() && contents.unchanged(cancel)
}

/// Everything that was read in a folder which goes to the Trash as one
/// item.
pub(super) struct Contents<'a> {
    pub(super) path: &'a Path,
    pub(super) root: &'a Stamp,
    pub(super) files: &'a [Entry],
    pub(super) folders: &'a [Entry],
    pub(super) mode: Walk<'a>,
}

impl Contents<'_> {
    /// Check the entire reviewed namespace, including empty directories. A
    /// matching total, directory timestamp or file identity alone is insufficient.
    pub(super) fn unchanged(&self, cancel: &AtomicBool) -> bool {
        let (path, root) = (self.path, self.root);
        let (entries, dirs) = (self.files, self.folders);
        let root_matches = || look(path).is_ok_and(|current| current == *root);
        if stopped(cancel) || !root_matches() {
            return false;
        }
        let recheck = Recheck {
            path,
            mode: self.mode,
            reviewed: entries
                .iter()
                .chain(dirs)
                .map(|e| (e.path.as_path(), &e.stamp))
                .collect(),
            same: AtomicUsize::new(0),
            cancel,
        };
        if recheck.reviewed.len() != entries.len() + dirs.len() || entries.is_empty() {
            return false;
        }
        let mut lanes = Lanes::default();
        let lane = lanes.drive(path);
        let same = walk::walk(&recheck, Plan::new(lanes.media), &[lane], cancel, |next| {
            next() == Some(true)
        });
        same && root_matches() && !stopped(cancel)
    }
}

/// The reviewed folder goes to the Trash as one item, which a file manager can
/// put back.
pub(super) fn folder(
    row: &Finding,
    cancel: &Arc<AtomicBool>,
    transfer: impl FnOnce(&Path, &Held, Verify) -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> io::Result<Destination> {
    let Review::Files {
        reviewed,
        root,
        entries,
        ..
    } = &*row.review
    else {
        return Err(changed());
    };
    let path = &reviewed.path;
    if !reviewed.leftover_target()
        || rule_key(reviewed) != rule_key(&row.rule)
        || row.files != entries.len() as u64
        || row.bytes
            != entries
                .iter()
                .fold(0u64, |sum, e| sum.saturating_add(e.stamp.bytes))
    {
        return Err(changed());
    }
    let held = take(path)?;
    if held.stamp() != root || !held.stamp().directory || !unchanged(&row.review, cancel) {
        return Err(changed());
    }
    let review = Arc::clone(&row.review);
    // Everything is compared once more, immediately before the move.
    let token = Arc::clone(cancel);
    let verify: Verify = Arc::new(move || unchanged(&review, &token));
    let destination = request(cancel, || transfer(path, &held, verify), ask)?;
    if destination == Destination::ConfirmedPermanent && !unchanged(&row.review, cancel) {
        return Err(changed());
    }
    Ok(destination)
}
