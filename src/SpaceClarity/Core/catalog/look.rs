//! Look through the folders that discovery has to read in full, on several
//! threads. What a file is comes from the list of its folder.
use super::*;
use crate::Core::{
    spacemap::{
        DirGuard, Entry, Frame, Listed,
        walk::{self, Begin, Folder, Inside, Opened, Parts, Survey},
    },
    threads::{Lanes, Plan},
};

fn unusable() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn date(nanoseconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_nanos(nanoseconds)
}

/// App folders that nothing has changed for a long time.
struct Old<'a> {
    paths: &'a [PathBuf],
    now: SystemTime,
}

/// The newest change and the size of the files, in one folder or batch.
struct Age {
    newest: SystemTime,
    bytes: u64,
}

impl Age {
    fn add(&mut self, more: &Self) -> Option<()> {
        self.newest = self.newest.max(more.newest);
        self.bytes = self.bytes.checked_add(more.bytes)?;
        Some(())
    }
}

impl Old<'_> {
    /// `None` for an entry that rules out its whole tree.
    fn age(&self, changed: SystemTime, bytes: u64) -> Option<Age> {
        age_ok(changed, self.now, LEFTOVER_DAYS).then_some(Age {
            newest: changed,
            bytes,
        })
    }

    fn root(&self, path: &Path) -> Option<Begin<Self>> {
        let parents = hold(path)?;
        let root = Frame::open(path).ok()?;
        let look = files::look(&root.guard).ok()?;
        Some(Begin::Walk {
            tree: parents,
            place: (),
            found: self.age(date(look.changed()), 0)?,
            root,
        })
    }
}

impl Survey for Old<'_> {
    type Tree = Vec<DirGuard>;
    type Place = ();
    type Found = Age;
    type Output = Option<u64>;

    fn begin(&self, tree: usize) -> Begin<Self> {
        self.root(&self.paths[tree]).unwrap_or(Begin::Done(None))
    }

    fn open(&self, _: &Self::Tree, folder: &Inside<'_>, _: &()) -> Opened<Age> {
        let opened = folder.open().and_then(|frame| {
            let changed = date(files::look(&frame.guard)?.changed());
            let age = self.age(changed, 0).ok_or_else(unusable)?;
            Ok((frame, age))
        });
        match opened {
            Ok((frame, age)) => Opened::Folder(frame, age),
            Err(e) => Opened::Lost(e),
        }
    }

    fn list(
        &self,
        _: &Self::Tree,
        folder: &mut Folder<'_, Self>,
        _: &(),
        found: &mut Age,
    ) -> io::Result<()> {
        loop {
            folder.go_on()?;
            match folder.next()? {
                None => return Ok(()),
                Some(Entry::Directory(path, number)) => folder.enter(path, number, ()),
                Some(Entry::File(file) | Entry::Link(file)) => {
                    let age = self.age(date(file.changed), file.bytes);
                    age.and_then(|age| found.add(&age)).ok_or_else(unusable)?;
                }
                // A socket, for example. Something uses this folder.
                Some(Entry::Special(_) | Entry::Skipped) => return Err(unusable()),
            }
        }
    }

    /// The list of a folder has everything that is needed.
    fn files(&self, _: &Self::Tree, _: Vec<Entry>) -> io::Result<Age> {
        Err(unusable())
    }

    fn finish(&self, _: usize, parents: &Self::Tree, found: io::Result<Parts<Age>>) -> Option<u64> {
        let mut sum = Age {
            newest: SystemTime::UNIX_EPOCH,
            bytes: 0,
        };
        for part in found.ok()?.iter() {
            sum.add(part)?;
        }
        revalidate_directories(parents).ok()?;
        (sum.bytes >= LEFTOVER_BYTES)
            .then_some(self.now.duration_since(sum.newest).ok()?.as_secs() / DAY)
    }
}

/// How many days ago anything last changed in each folder, including the
/// folder itself and everything below it. `None` if that is too recent, if
/// the files are too small, or if a skipped, special or replaced entry leaves
/// the answer open.
pub(super) fn old_trees(paths: &[PathBuf], now: SystemTime, stop: &AtomicBool) -> Vec<Option<u64>> {
    let mut lanes = Lanes::default();
    let places: Vec<_> = paths.iter().map(|path| lanes.drive(path)).collect();
    let old = Old { paths, now };
    walk::walk(&old, Plan::new(lanes.media), &places, stop, |next| {
        paths.iter().map(|_| next().flatten()).collect()
    })
}

/// A file in Downloads that nobody has used for a while.
pub(super) struct Unused {
    pub(super) path: PathBuf,
    pub(super) installer: bool,
    pub(super) days: u64,
}

struct Downloads<'a> {
    root: &'a Path,
    now: SystemTime,
}

impl Downloads<'_> {
    /// Subfolders can contain unpacked applications. Keep installer
    /// extensions out of both lists below Downloads.
    fn unused(&self, file: &Listed) -> Option<Unused> {
        let installer = installer(&file.path);
        if installer {
            if file.path.parent() != Some(self.root) {
                return None;
            }
        } else if file.bytes < LARGE_DOWNLOAD {
            return None;
        }
        // The list has no date for the last time that somebody read it.
        let look = files::look_at(&file.path).ok()?;
        if look.id() != file.id {
            return None;
        }
        let days = self.now.duration_since(last_touched(&look, !installer));
        let days = days.ok()?.as_secs() / DAY;
        (days
            >= if installer {
                INSTALLER_DAYS
            } else {
                DOWNLOAD_DAYS
            })
        .then(|| Unused {
            path: file.path.clone(),
            installer,
            days,
        })
    }
}

impl Survey for Downloads<'_> {
    type Tree = Vec<DirGuard>;
    type Place = ();
    type Found = Vec<Unused>;
    type Output = Vec<Unused>;

    /// A folder that changed takes only its own files off the list.
    const WHOLE: bool = false;

    fn begin(&self, _: usize) -> Begin<Self> {
        match (hold(self.root), Frame::open(self.root)) {
            (Some(parents), Ok(root)) => Begin::Walk {
                tree: parents,
                root,
                place: (),
                found: Vec::new(),
            },
            _ => Begin::Done(Vec::new()),
        }
    }

    fn open(&self, _: &Self::Tree, folder: &Inside<'_>, _: &()) -> Opened<Vec<Unused>> {
        match folder.open() {
            Ok(frame) => Opened::Folder(frame, Vec::new()),
            Err(_) => Opened::Skip(None),
        }
    }

    fn list(
        &self,
        _: &Self::Tree,
        folder: &mut Folder<'_, Self>,
        _: &(),
        found: &mut Vec<Unused>,
    ) -> io::Result<()> {
        loop {
            folder.go_on()?;
            match folder.next_inventory(|_, _, _| ())? {
                None => return Ok(()),
                Some(Entry::Directory(path, number)) => folder.enter(path, number, ()),
                Some(Entry::File(file)) => found.extend(self.unused(&file)),
                Some(_) => (),
            }
        }
    }

    fn files(&self, _: &Self::Tree, _: Vec<Entry>) -> io::Result<Vec<Unused>> {
        Ok(Vec::new())
    }

    fn finish(
        &self,
        _: usize,
        parents: &Self::Tree,
        found: io::Result<Parts<Vec<Unused>>>,
    ) -> Vec<Unused> {
        let mut files = Vec::new();
        if let Ok(found) = found
            && revalidate_directories(parents).is_ok()
        {
            found.all(|part| files.extend(part));
        }
        files
    }
}

/// Installers directly in Downloads, and large files anywhere below it.
pub(super) fn downloads(root: &Path, now: SystemTime, stop: &AtomicBool) -> Vec<Unused> {
    let mut lanes = Lanes::default();
    let lane = lanes.drive(root);
    let downloads = Downloads { root, now };
    walk::walk(&downloads, Plan::new(lanes.media), &[lane], stop, |next| {
        next().unwrap_or_default()
    })
}
