//! What goes to the Trash because somebody chose it: a file, or a folder as
//! one item. Everything in a folder is read first, and once more right before
//! it moves, so nothing goes along that wasn't there.
use super::*;
use crate::Core::{
    spacemap::walk::{self, Begin, Folder, Inside, Opened, Parts, Survey},
    threads::{Lanes, Plan},
};
use catalog::guarded::Guarded;
use fs_guard::Held;
use trashing::{Contents, Verify, request};

/// Moves a folder to the Trash. The last argument checks it once more.
pub(super) type Transfer<'a> = &'a dyn Fn(&Path, &Held, Verify) -> io::Result<()>;

/// Whether a folder can go to the Trash, as far as the folder itself
/// tells. What is in it isn't looked at.
pub(super) fn movable(path: &Path, protected: &ProtectedDirectories) -> bool {
    look(path).is_ok_and(|stamp| stamp.directory && Walk::Whole(protected).allows(&stamp))
}

/// A folder and everything in it, as it was read.
pub(super) struct Whole {
    path: PathBuf,
    root: Stamp,
    files: Vec<Entry>,
    folders: Vec<Entry>,
    protected: Arc<ProtectedDirectories>,
}

/// What became of an item.
pub(super) enum Retired {
    Trashed {
        files: u64,
        bytes: u64,
    },
    /// Its drive has no Trash, and somebody agreed to this. Files that
    /// couldn't be deleted are still there.
    Deleted {
        gone: Vec<PathBuf>,
        bytes: u64,
        kept: Vec<(PathBuf, Explanation)>,
    },
}

impl Retired {
    /// Add it to the results. `gone` gets what is no longer in its place.
    pub(super) fn record(self, path: &Path, out: &mut Outcome, gone: &mut HashSet<PathBuf>) {
        match self {
            Self::Trashed { files, bytes } => {
                out.removed += files;
                out.trashed_files += files;
                out.trashed_bytes = out.trashed_bytes.saturating_add(bytes);
                gone.insert(path.to_owned());
            }
            Self::Deleted {
                gone: files,
                bytes,
                kept,
            } => {
                out.removed += files.len() as u64;
                out.bytes = out.bytes.saturating_add(bytes);
                if kept.is_empty() {
                    gone.insert(path.to_owned());
                } else {
                    gone.extend(files);
                }
                for (path, explanation) in kept {
                    out.skip(path.to_string_lossy().into_owned(), explanation);
                }
            }
        }
    }
}

/// Move a file to the Trash. If its drive has none, `ask` decides whether it
/// is deleted instead.
pub(super) fn retire_file(
    path: &Path,
    file: &Held,
    cancel: &AtomicBool,
    transfer: impl FnOnce(&Path, &Held) -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> io::Result<Retired> {
    let (files, bytes) = (1, file.stamp().bytes);
    if request(cancel, || transfer(path, file), ask)? == Destination::Trashed {
        return Ok(Retired::Trashed { files, bytes });
    }
    // The question can have been open for a long time.
    let again = take(path)?;
    if again.stamp() != file.stamp() {
        return Err(changed());
    }
    again.remove()?;
    Ok(Retired::Deleted {
        gone: vec![path.to_owned()],
        bytes,
        kept: Vec::new(),
    })
}

impl Whole {
    /// Read a folder, and make sure that it is the one that was found if that
    /// is known. Fails if there is anything in it that can't go along.
    pub(super) fn read(
        path: &Path,
        expected: Option<&Identity>,
        cancel: &AtomicBool,
    ) -> io::Result<(Held, Self)> {
        let protected = protected_directories()?;
        let held = take(path)?;
        let root = held.stamp().clone();
        if !root.directory
            || expected.is_some_and(|expected| root.id != *expected)
            || !Walk::Whole(&protected).allows(&root)
            || Guarded::new().keep(&path.to_string_lossy(), true)
        {
            return Err(changed());
        }
        let reader = Reader {
            path,
            mode: Walk::Whole(&protected),
            cancel,
        };
        let mut lanes = Lanes::default();
        let lane = lanes.drive(path);
        let found = walk::walk(&reader, Plan::new(lanes.media), &[lane], cancel, |next| {
            next()
        });
        let (files, folders) = found.ok_or(io::ErrorKind::Interrupted)??;
        let whole = Self {
            path: path.to_owned(),
            root,
            files,
            folders,
            protected: Arc::new(protected),
        };
        Ok((held, whole))
    }

    pub(super) fn files(&self) -> &[Entry] {
        &self.files
    }

    /// The space that is free once all of it is gone.
    pub(super) fn bytes(&self) -> u64 {
        measure::freed(&self.files)
    }

    /// Whether this can be what the map shows. That counts a file with several
    /// names once, which can be in another folder.
    pub(super) fn fits(&self, files: u64, bytes: u64) -> bool {
        let (mut least, mut more) = ((0, 0), (0, 0));
        for file in self.files.iter().filter(|file| file.stamp.ordinary) {
            let sum = if file.stamp.names > 1 {
                &mut more
            } else {
                &mut least
            };
            sum.0 += 1;
            sum.1 += file.stamp.bytes;
        }
        (least.0..=least.0 + more.0).contains(&files)
            && (least.1..=least.1 + more.1).contains(&bytes)
    }

    /// Whether everything is still as it was read, and no program uses it.
    fn unchanged(&self, cancel: &AtomicBool) -> bool {
        let contents = Contents {
            path: &self.path,
            root: &self.root,
            files: &self.files,
            folders: &self.folders,
            mode: Walk::Whole(&self.protected),
        };
        contents.unchanged(cancel)
    }

    /// Move the folder to the Trash. If its drive has none, `ask` decides
    /// whether it is deleted instead.
    pub(super) fn retire(
        self,
        held: Held,
        (cancel, progress): (&Arc<AtomicBool>, &Progress),
        transfer: Transfer<'_>,
        ask: impl FnOnce(&io::Error) -> bool,
    ) -> io::Result<Retired> {
        if !self.unchanged(cancel) {
            return Err(changed());
        }
        let (whole, token) = (Arc::new(self), cancel.clone());
        let shared = whole.clone();
        let verify: Verify = Arc::new(move || shared.unchanged(&token));
        let result = request(cancel, || transfer(&whole.path, &held, verify), ask)?;
        drop(held);
        if result == Destination::ConfirmedPermanent {
            return Ok(whole.delete(cancel, progress));
        }
        let (files, bytes) = (whole.files.len() as u64, whole.bytes());
        progress.advance(files);
        Ok(Retired::Trashed { files, bytes })
    }

    /// Delete the files one by one, and then the folders that are empty.
    fn delete(&self, cancel: &AtomicBool, progress: &Progress) -> Retired {
        let delete = |entry: &Entry| -> io::Result<()> {
            let item = take(&entry.path)?;
            let now = item.stamp();
            // Deleting files has changed the folder's date.
            if now.id != entry.stamp.id || (!now.directory && *now != entry.stamp) {
                return Err(changed());
            }
            // It can go to the Trash with its folder, but not for good.
            if now.readonly {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            item.remove()
        };
        let results = remove::each(&self.path, &self.files, |file| {
            if stopped(cancel) {
                return Err(CANCELLED);
            }
            let result = delete(file).map_err(|error| file_failure(&error));
            progress.advance(1);
            result
        });
        let (mut gone, mut kept) = (Vec::new(), Vec::new());
        for (file, result) in self.files.iter().zip(results) {
            match result {
                Ok(()) => gone.push(file.clone()),
                Err(reason) => kept.push((file.path.clone(), reason)),
            }
        }
        if kept.is_empty() {
            for level in remove::levels(self.folders.iter()) {
                remove::each(&self.path, &level, |folder| delete(folder).is_ok());
            }
            let _ = delete(&Entry {
                path: self.path.clone(),
                stamp: self.root.clone(),
            });
        }
        Retired::Deleted {
            bytes: measure::freed(&gone),
            gone: gone.into_iter().map(|file| file.path).collect(),
            kept,
        }
    }
}

/// Lists everything in a folder. Nothing may be left out.
struct Reader<'a> {
    path: &'a Path,
    mode: Walk<'a>,
    cancel: &'a AtomicBool,
}

/// Why an item can't go along.
fn refusal(path: &Path) -> io::Error {
    take(path).map_or_else(|error| error, |_| changed())
}

impl Survey for Reader<'_> {
    type Tree = ();
    type Place = ();
    /// Files, and folders.
    type Found = (Vec<Entry>, Vec<Entry>);
    type Output = io::Result<Self::Found>;

    fn begin(&self, _: usize) -> Begin<Self> {
        match Frame::open(self.path) {
            Ok(root) => Begin::Walk {
                tree: (),
                root,
                place: (),
                found: Default::default(),
            },
            Err(error) => Begin::Done(Err(error)),
        }
    }

    fn open(&self, _: &(), folder: &Inside<'_>, _: &()) -> Opened<Self::Found> {
        match self.mode.folder(folder, None) {
            Some((frame, stamp)) => {
                let path = folder.path.to_owned();
                Opened::Folder(frame, (Vec::new(), vec![Entry { path, stamp }]))
            }
            None => Opened::Lost(refusal(folder.path)),
        }
    }

    fn list(
        &self,
        _: &(),
        folder: &mut Folder<'_, Self>,
        _: &(),
        _: &mut Self::Found,
    ) -> io::Result<()> {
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

    fn files(&self, _: &(), files: Vec<ScanEntry>) -> io::Result<Self::Found> {
        let mut found = Vec::with_capacity(files.len());
        for file in files {
            if stopped(self.cancel) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let (path, stamp) = self.mode.file(&file, None).ok_or_else(changed)?;
            found.push(Entry {
                path: path.to_owned(),
                stamp,
            });
        }
        Ok((found, Vec::new()))
    }

    fn finish(&self, _: usize, _: &(), found: io::Result<Parts<Self::Found>>) -> Self::Output {
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        found?.all(|(more, inside)| {
            files.extend(more);
            folders.extend(inside);
        });
        Ok((files, folders))
    }
}
