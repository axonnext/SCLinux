//! Removes a folder with everything in it, on several threads. Every step goes
//! through a folder that is open, so nothing outside can take its place.
//! Links are removed and never followed, and other drives are left alone.
use super::files::{self, Kind};
use crate::Core::threads::{self, Crew, Job, Medium, Plan};
use std::{
    ffi::{CStr, CString},
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// Folders handed to the other threads at a time.
const HANDFUL: usize = 32;

struct Folder {
    open: OwnedFd,
    name: CString,
    above: Option<Arc<Folder>>,
    /// Something in it has to stay, so the folder does too.
    kept: AtomicBool,
}

struct Clear<'a> {
    /// The folder that the first one is in.
    place: BorrowedFd<'a>,
    /// Only what is seen through this mount goes.
    mount: u64,
    error: Mutex<Option<io::Error>>,
}

/// A folder by its name in another one.
struct Task {
    name: CString,
    above: Option<Arc<Folder>>,
}

impl Clear<'_> {
    fn keep(&self, folder: Option<&Arc<Folder>>, error: io::Error) {
        if let Some(folder) = folder {
            folder.kept.store(true, Ordering::Relaxed);
        }
        let mut first = self.error.lock().unwrap_or_else(PoisonError::into_inner);
        first.get_or_insert(error);
    }

    /// Remove folders that are empty now. The last thread in one does it.
    fn leave(&self, folder: Arc<Folder>) {
        let mut next = Some(folder);
        while let Some(folder) = next {
            let Some(folder) = Arc::into_inner(folder) else {
                return;
            };
            let place = folder
                .above
                .as_ref()
                .map_or(self.place, |above| above.open.as_fd());
            if folder.kept.load(Ordering::Relaxed) {
                if let Some(above) = &folder.above {
                    above.kept.store(true, Ordering::Relaxed);
                }
            } else if let Err(error) = gone(files::remove(place, &folder.name, true)) {
                self.keep(folder.above.as_ref(), error);
            }
            next = folder.above;
        }
    }

    fn open(&self, task: &Task) -> io::Result<OwnedFd> {
        let place = task
            .above
            .as_ref()
            .map_or(self.place, |above| above.open.as_fd());
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;
        let folder = match files::open_in(place, &task.name, flags) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                // Some programs take away the right to change a folder. Its
                // owner can have it back.
                files::allow_changes_in(place, &task.name)?;
                files::open_in(place, &task.name, flags)?
            }
            result => result?,
        };
        let look = files::look(&folder)?;
        if look.mount() != self.mount {
            return Err(io::Error::other("There is another drive in this folder."));
        }
        if look.mode() & 0o300 != 0o300 {
            // If this isn't allowed, the first file says so.
            let _ = files::allow_changes(folder.as_fd());
        }
        Ok(folder)
    }
}

/// Something that is no longer there doesn't have to be removed.
fn gone(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

impl Job for Clear<'_> {
    type Task = Task;

    fn run(&self, task: Task, crew: &Crew<'_, '_, Self>) -> u64 {
        let open = match self.open(&task) {
            Ok(open) => open,
            Err(error) => {
                if gone(Err(error)).is_err() {
                    let name = task.name.to_string_lossy();
                    let error = io::Error::other(format!("{name} could not be opened."));
                    self.keep(task.above.as_ref(), error);
                }
                if let Some(above) = task.above {
                    self.leave(above);
                }
                return 1;
            }
        };
        let folder = Arc::new(Folder {
            open,
            name: task.name,
            above: task.above,
            kept: AtomicBool::new(false),
        });
        let mut count = 1;
        let mut waiting = Vec::new();
        match files::names(folder.open.as_fd()) {
            Ok(mut names) => {
                while let Some((name, _)) = names.next() {
                    count += 1;
                    let is_folder = files::look_in(folder.open.as_fd(), name)
                        .is_ok_and(|look| look.kind() == Kind::Folder);
                    if is_folder {
                        waiting.push(Task {
                            name: name.to_owned(),
                            above: Some(folder.clone()),
                        });
                        if waiting.len() >= HANDFUL {
                            crew.add(0, waiting.drain(..));
                        }
                    } else if let Err(e) = gone(files::remove(folder.open.as_fd(), name, false)) {
                        self.keep(Some(&folder), e);
                    }
                }
                if let Some(error) = names.error {
                    self.keep(Some(&folder), error);
                }
            }
            Err(error) => self.keep(Some(&folder), error),
        }
        crew.add(0, waiting);
        self.leave(folder);
        count
    }
}

/// Remove a file, a link or a whole folder by its name in an open folder. An
/// error says why something had to stay. The rest is gone then.
pub(crate) fn remove_all(place: BorrowedFd<'_>, name: &CStr, medium: Medium) -> io::Result<()> {
    let look = files::look_in(place, name)?;
    if look.kind() != Kind::Folder {
        return files::remove(place, name, false);
    }
    let clear = Clear {
        place,
        mount: files::look(place)?.mount(),
        error: Mutex::new(None),
    };
    threads::run(&clear, Plan::new(vec![medium]), |crew| {
        crew.add(
            0,
            [Task {
                name: name.to_owned(),
                above: None,
            }],
        );
        crew.help(|| false);
    });
    let error = clear
        .error
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::threads::with_threads;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::PathBuf,
    };

    fn scratch(name: &str) -> PathBuf {
        let path =
            crate::Core::tests_folder().join(format!("sc-clear-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        path.canonicalize().unwrap()
    }

    #[test]
    fn everything_in_a_folder_goes_and_nothing_else() {
        for threads in [1, 4] {
            let scratch = scratch(&format!("all-{threads}"));
            let outside = scratch.join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("stays"), "text").unwrap();
            for folder in 0..40 {
                let folder = scratch.join(format!("old/{folder}/a/b/c"));
                fs::create_dir_all(&folder).unwrap();
                for file in 0..5 {
                    fs::write(folder.join(format!("../{file}")), "text").unwrap();
                }
            }
            symlink(&outside, scratch.join("old/link")).unwrap();
            symlink(outside.join("stays"), scratch.join("old/7/alias")).unwrap();
            // As Go leaves the folders of what it downloaded.
            fs::set_permissions(scratch.join("old/3/a"), fs::Permissions::from_mode(0o555))
                .unwrap();
            let place = files::open_folder(&scratch).unwrap();
            with_threads(threads, || {
                remove_all(place.as_fd(), c"old", Medium::Solid).unwrap();
            });
            assert!(!scratch.join("old").exists() && outside.join("stays").exists());
            remove_all(place.as_fd(), c"outside", Medium::Disk).unwrap();
            let missing = remove_all(place.as_fd(), c"outside", Medium::Disk);
            assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
            fs::remove_dir(&scratch).unwrap();
        }
    }
}
