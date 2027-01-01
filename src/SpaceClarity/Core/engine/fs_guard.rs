//! What a file or folder is, so that nothing else can take its place between a
//! review and its cleanup. Every step goes through the folder that it is in,
//! which stays open, and no part of a path is ever a link.
use crate::Core::{
    platform::files::{self, Kind, Look, Peace},
    spacemap::{Entry, Listed},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs::File,
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::{Component, Path},
    time::{Duration, SystemTime},
};

/// A file's number on its drive, and when it was made. Linux gives the number
/// of a deleted file to a new one soon.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub(super) struct Identity {
    drive: u64,
    number: u64,
    born: u64,
}

impl Identity {
    /// Only files on the same drive can become one.
    pub(super) fn beside(&self, other: &Self) -> bool {
        self.drive == other.drive
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Stamp {
    pub id: Identity,
    pub directory: bool,
    pub link: bool,
    /// Sockets, pipes and links aren't.
    pub ordinary: bool,
    /// Nobody may write to it, not even its owner.
    pub readonly: bool,
    /// What it takes up on the drive.
    pub bytes: u64,
    /// How much is in it.
    pub length: u64,
    pub modified: SystemTime,
    /// How many names it has.
    pub names: u32,
}

/// Whether it is the same, with the same contents. How much space these take
/// up can change by itself, once Linux has written them to the drive.
impl PartialEq for Stamp {
    fn eq(&self, other: &Self) -> bool {
        let part = |stamp: &Self| {
            let Self {
                directory,
                link,
                ordinary,
                readonly,
                length,
                modified,
                ..
            } = *stamp;
            (directory, link, ordinary, readonly, length, modified)
        };
        self.id == other.id && part(self) == part(other)
    }
}
impl Eq for Stamp {}

fn time(nanoseconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_nanos(nanoseconds)
}

impl Stamp {
    pub(super) fn new(look: &Look) -> Self {
        let (drive, number) = look.id();
        Self {
            id: Identity {
                drive,
                number,
                born: look.born(),
            },
            directory: look.kind() == Kind::Folder,
            link: look.kind() == Kind::Link,
            ordinary: look.kind() == Kind::File,
            readonly: look.kind() != Kind::Link && look.read_only(),
            bytes: look.disk(),
            length: look.bytes(),
            modified: time(look.changed()),
            names: look.names(),
        }
    }

    /// The stamp of what the list of its folder has. `None` for a folder.
    pub(super) fn listed(entry: &Entry) -> Option<(&Path, Self)> {
        let (file, link, ordinary) = match entry {
            Entry::File(file) => (file, false, true),
            Entry::Link(file) => (file, true, false),
            Entry::Special(file) => (file, false, false),
            Entry::Skipped | Entry::Directory(..) => return None,
        };
        let stamp = Self {
            id: Identity {
                drive: file.id.0,
                number: file.id.1,
                born: file.born,
            },
            directory: false,
            link,
            ordinary,
            readonly: !link && file.read_only,
            bytes: file.bytes,
            length: file.length,
            modified: time(file.changed),
            names: file.names,
        };
        Some((&file.path, stamp))
    }

    /// The number of the drive that it is on.
    pub(super) fn drive(&self) -> u64 {
        self.id.drive
    }

    /// Whether this is the file that the list of a folder had, with the same
    /// contents.
    pub(super) fn same_as(&self, file: &Listed) -> bool {
        let id = (self.id.drive, self.id.number, self.id.born);
        id == (file.id.0, file.id.1, file.born)
            && self.ordinary
            && self.length == file.length
            && self.modified == time(file.changed)
    }

    pub(super) fn readonly_cache_file(&self) -> bool {
        self.ordinary && self.readonly
    }
}

fn rejected(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The same error as from Linux when something is busy.
fn in_use() -> io::Error {
    io::Error::from_raw_os_error(libc::EBUSY)
}

pub(crate) fn regular_absolute(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|item| matches!(item, Component::ParentDir))
}

/// A folder that is open, and the name of something in it.
struct Place {
    folder: OwnedFd,
    name: CString,
}

impl Place {
    fn of(path: &Path) -> io::Result<Self> {
        if !regular_absolute(path) {
            return Err(rejected("Expected an absolute local path"));
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(rejected("Expected something in a folder"));
        };
        Ok(Self {
            folder: files::open(folder, libc::O_PATH | libc::O_DIRECTORY)?,
            name: files::c(name)?,
        })
    }

    fn look(&self) -> io::Result<Look> {
        files::look_in(self.folder.as_fd(), &self.name)
    }

    fn open(&self, flags: libc::c_int) -> io::Result<OwnedFd> {
        let open = |more| files::open_in(self.folder.as_fd(), &self.name, flags | more);
        // Reading would count as somebody's use of the file. Only its owner
        // can prevent that.
        match open(libc::O_NOATIME) {
            Err(error) if error.raw_os_error() == Some(libc::EPERM) => open(0),
            result => result,
        }
    }
}

/// What a path leads to now.
pub(super) fn look(path: &Path) -> io::Result<Stamp> {
    full_look(path).map(|look| Stamp::new(&look))
}

pub(super) fn full_look(path: &Path) -> io::Result<Look> {
    if path.parent().is_none() && regular_absolute(path) {
        return files::look(files::hold(path)?);
    }
    Place::of(path)?.look()
}

/// Something that is held, with the folder that it is in.
pub(super) struct Held {
    place: Place,
    open: OwnedFd,
    stamp: Stamp,
}

impl Held {
    pub(super) fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    /// Whether its name still leads to it.
    fn check(&self) -> io::Result<()> {
        if Stamp::new(&self.place.look()?).id == self.stamp.id {
            Ok(())
        } else {
            Err(rejected("Object changed after opening it"))
        }
    }

    /// Delete it. Linux only does that for an empty folder.
    pub(super) fn remove(self) -> io::Result<()> {
        self.check()?;
        let folder = self.place.folder.as_fd();
        files::remove(folder, &self.place.name, self.stamp.directory)
    }

    /// The same where a program took away the right to change its folders.
    pub(super) fn remove_by_force(self) -> io::Result<()> {
        self.check()?;
        let (place, name) = (&self.place, &self.place.name);
        match files::remove(place.folder.as_fd(), name, self.stamp.directory) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                files::allow_changes_by_path(place.folder.as_fd())?;
                files::remove(place.folder.as_fd(), name, self.stamp.directory)
            }
            result => result,
        }
    }
}

impl AsFd for Held {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.open.as_fd()
    }
}

/// Hold something that is about to be deleted or moved. A file that another
/// program has open is in use.
pub(super) fn take(path: &Path) -> io::Result<Held> {
    let place = Place::of(path)?;
    let look = place.look()?;
    if look.fixed() {
        // An administrator has made sure that nobody changes it.
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let flags = libc::O_RDONLY | libc::O_NONBLOCK;
    let read = (look.kind() == Kind::File).then(|| place.open(flags));
    let open = match read {
        Some(Ok(file)) => {
            let file = File::from(file);
            // Linux can't always tell. Other accounts only hear about their
            // own files, for example.
            if let Ok(Some(false)) = files::keep_to_oneself(&file, Peace::Unused) {
                return Err(in_use());
            }
            file.into()
        }
        // Whether it can go depends on its folder, not on what is in it.
        _ => place.open(libc::O_PATH)?,
    };
    held(place, open, &look)
}

/// The same for a file whose contents are needed. `peace` says what other
/// programs may do with it until it is closed.
pub(super) fn read(path: &Path, peace: Option<Peace>) -> io::Result<(File, Stamp)> {
    let place = Place::of(path)?;
    let look = place.look()?;
    if look.kind() != Kind::File {
        return Err(rejected("Expected an ordinary file"));
    }
    let file = File::from(place.open(libc::O_RDONLY | libc::O_NONBLOCK)?);
    if let Some(peace) = peace
        && files::keep_to_oneself(&file, peace)? == Some(false)
    {
        return Err(in_use());
    }
    let held = held(place, file.into(), &look)?;
    Ok((held.open.into(), held.stamp))
}

/// The same for a file that is written again with what is in it. No other
/// program has it open, and those that want to open it have to wait.
pub(super) fn rewrite(path: &Path) -> io::Result<(File, Stamp)> {
    let place = Place::of(path)?;
    let look = place.look()?;
    if look.kind() != Kind::File {
        return Err(rejected("Expected an ordinary file"));
    }
    let file = File::from(place.open(libc::O_RDWR | libc::O_NONBLOCK)?);
    if files::keep_to_oneself(&file, Peace::Unused)? != Some(true) {
        return Err(in_use());
    }
    let held = held(place, file.into(), &look)?;
    Ok((held.open.into(), held.stamp))
}

/// Whether this account may change what is in a file.
pub(super) fn may_change(path: &Path) -> io::Result<bool> {
    let place = Place::of(path)?;
    files::may_write_in(place.folder.as_fd(), &place.name)
}

fn held(place: Place, open: OwnedFd, before: &Look) -> io::Result<Held> {
    let stamp = Stamp::new(&files::look(&open)?);
    if stamp != Stamp::new(before) {
        return Err(rejected("Object changed while opening it"));
    }
    Ok(Held { place, open, stamp })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::PathBuf,
    };

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                crate::Core::tests_folder().join(format!("sc-guard-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_stamp_tells_files_apart_and_notices_changes() {
        let scratch = Scratch::new("stamp");
        let (one, two) = (scratch.0.join("one"), scratch.0.join("two"));
        fs::write(&one, [1; 5000]).unwrap();
        let first = look(&one).unwrap();
        assert!(first.ordinary && !first.directory && !first.readonly);
        assert_eq!((first.length, first.bytes, first.names), (5000, 8192, 1));
        assert_eq!(look(&one).unwrap(), first);
        // Another file with the same contents, name and date.
        fs::copy(&one, &two).unwrap();
        fs::File::options()
            .write(true)
            .open(&two)
            .unwrap()
            .set_modified(first.modified)
            .unwrap();
        fs::rename(&two, &one).unwrap();
        assert_ne!(look(&one).unwrap(), first);
        // The same file with other contents.
        let before = look(&one).unwrap();
        fs::write(&one, [2; 5000]).unwrap();
        assert_ne!(look(&one).unwrap(), before);
        assert!(look(&scratch.0).unwrap().directory);
        assert!(look(Path::new("/")).unwrap().directory);
        assert!(look(Path::new("relative")).is_err());
        assert!(look(&scratch.0.join("../one")).is_err());
    }

    #[test]
    fn only_what_is_held_is_removed() {
        let scratch = Scratch::new("remove");
        let (path, other) = (scratch.0.join("file"), scratch.0.join("other"));
        fs::write(&path, "first").unwrap();
        fs::write(&other, "second").unwrap();
        let held = take(&path).unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(held.remove().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        take(&path).unwrap().remove().unwrap();
        assert!(!path.exists());
        // A link goes, and what it leads to stays.
        fs::write(&other, "text").unwrap();
        symlink(&other, &path).unwrap();
        take(&path).unwrap().remove().unwrap();
        assert!(other.exists() && path.symlink_metadata().is_err());
        // A folder only goes when it is empty.
        let folder = scratch.0.join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), "").unwrap();
        assert!(take(&folder).unwrap().remove().is_err());
        fs::remove_file(folder.join("inside")).unwrap();
        take(&folder).unwrap().remove().unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn a_file_that_another_program_has_open_stays() {
        let scratch = Scratch::new("busy");
        let path = scratch.0.join("file");
        fs::write(&path, "text").unwrap();
        let reader = File::open(&path).unwrap();
        let busy = take(&path).map(drop).unwrap_err();
        if files::keep_to_oneself(&reader, Peace::Unwritten)
            .unwrap()
            .is_none()
        {
            return; // This drive can't tell.
        }
        assert_eq!(busy.kind(), io::ErrorKind::ResourceBusy);
        // Reading it at the same time is fine, but not writing.
        drop(reader);
        let reader = File::open(&path).unwrap();
        assert!(read(&path, Some(Peace::Unwritten)).is_ok());
        drop(reader);
        let writer = fs::File::options().append(true).open(&path).unwrap();
        assert!(read(&path, None).is_ok());
        let busy = read(&path, Some(Peace::Unwritten)).map(drop).unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::ResourceBusy);
        drop(writer);
        take(&path).unwrap().remove().unwrap();
    }

    #[test]
    fn nothing_is_reached_through_a_link() {
        let scratch = Scratch::new("link");
        fs::create_dir(scratch.0.join("real")).unwrap();
        fs::write(scratch.0.join("real/file"), "text").unwrap();
        symlink(scratch.0.join("real"), scratch.0.join("link")).unwrap();
        for path in ["link/file", "link/../real/file"] {
            let path = scratch.0.join(path);
            assert!(look(&path).is_err() && take(&path).is_err());
            assert!(read(&path, None).is_err());
        }
        symlink("file", scratch.0.join("real/alias")).unwrap();
        let alias = scratch.0.join("real/alias");
        assert!(!look(&alias).unwrap().ordinary && read(&alias, None).is_err());
    }

    #[test]
    fn what_go_left_read_only_can_be_removed() {
        let scratch = Scratch::new("force");
        let folder = scratch.0.join("module");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("file"), "text").unwrap();
        fs::set_permissions(folder.join("file"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let held = take(&folder.join("file")).unwrap();
        assert!(held.stamp().readonly_cache_file());
        held.remove_by_force().unwrap();
        assert!(!folder.join("file").exists());
    }
}
