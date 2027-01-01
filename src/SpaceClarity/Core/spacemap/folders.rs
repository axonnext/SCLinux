//! Folders that are open. Their lists come from the open folder itself, so a
//! change to a path above can't lead the reading somewhere else, and no part
//! of a path is ever a link.
use super::Gap;
use crate::Core::platform::{
    drives,
    files::{self, Kind, Look, Names},
    owner::Account,
};
use std::{
    ffi::{CStr, OsStr},
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
};

/// A file as the list of its folder has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub path: PathBuf,
    /// What it takes up on the drive.
    pub bytes: u64,
    /// How much is in it. More than it takes up if it has holes.
    pub length: u64,
    /// The number of its file system, and its own number there.
    pub id: (u64, u64),
    /// When its contents last changed, in nanoseconds since 1970.
    pub changed: u64,
    /// When it was made, or zero if the drive doesn't say.
    pub born: u64,
    pub owner: Account,
    /// How many names it has.
    pub names: u32,
    /// Nobody may write to it, not even its owner.
    pub read_only: bool,
}

impl Listed {
    pub(crate) fn new(path: PathBuf, look: &Look) -> Self {
        Self {
            path,
            bytes: look.disk(),
            length: look.bytes(),
            id: look.id(),
            changed: look.changed(),
            born: look.born(),
            owner: look.owner(),
            names: look.names(),
            read_only: look.read_only(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Entry {
    /// Something that is no part of the drive, or that couldn't be read.
    Skipped,
    /// With its number, so another folder can't take its place.
    Directory(PathBuf, u64),
    File(Listed),
    /// A link. Nothing follows it, and it takes up no space.
    Link(Listed),
    /// A socket, a pipe or a device. Nothing is ever read from it.
    Special(Listed),
}

/// Where a folder leads that isn't simply read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Elsewhere {
    /// Another drive is mounted there, or something that is no drive.
    Mount(u64),
    /// Btrfs has an earlier state of some files there. What they still share
    /// with today's files takes up no space.
    Snapshot,
}

/// Everything that the list of a folder can have in it.
pub(super) enum Record {
    Entry(Entry),
    Away(PathBuf, Elsewhere, u64),
    Failed(PathBuf, io::Error),
}

/// Holds a folder without reading it.
pub(crate) struct DirGuard {
    path: PathBuf,
    folder: OwnedFd,
    id: (u64, u64),
    born: u64,
    mount: u64,
}

pub(super) fn invalid_directory() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a local folder without a link",
    )
}

pub(super) fn changed_directory() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Folder changed during access",
    )
}

impl DirGuard {
    fn new(path: &Path, folder: OwnedFd) -> io::Result<Self> {
        let look = files::look(&folder)?;
        Self::with(path, folder, &look)
    }

    fn with(path: &Path, folder: OwnedFd, look: &Look) -> io::Result<Self> {
        if look.kind() != Kind::Folder {
            return Err(invalid_directory());
        }
        Ok(Self {
            path: path.to_owned(),
            folder,
            id: look.id(),
            born: look.born(),
            mount: look.mount(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The number of this folder on its drive.
    pub(crate) fn number(&self) -> u64 {
        self.id.1
    }

    /// The number of the file system that it is on.
    pub(super) fn drive(&self) -> u64 {
        self.id.0
    }

    /// Which mount it is seen through.
    pub(super) fn mount(&self) -> u64 {
        self.mount
    }

    /// Hold a folder. That needs no permission to read it.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let folder = files::open(path, libc::O_PATH | libc::O_DIRECTORY).map_err(no_link)?;
        Self::new(path, folder)
    }

    /// Whether the path still leads to this folder.
    pub(crate) fn revalidate(&self) -> io::Result<()> {
        let now = Self::open(&self.path)?;
        self.same(now.id, now.born, now.mount)
    }

    /// Whether it still has its name in the folder that it was found in. That
    /// one is checked in the same way when it is left.
    pub(super) fn still_in(&self, above: &Self) -> io::Result<()> {
        let name = self.path.file_name().ok_or_else(invalid_directory)?;
        let now = files::look_in(above.as_fd(), &files::c(name)?)?;
        self.same(now.id(), now.born(), now.mount())
    }

    fn same(&self, id: (u64, u64), born: u64, mount: u64) -> io::Result<()> {
        if (id, born, mount) == (self.id, self.born, self.mount) {
            Ok(())
        } else {
            Err(changed_directory())
        }
    }
}

impl AsFd for DirGuard {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.folder.as_fd()
    }
}

/// A link in a path is no place for SpaceClarity, and no failure either.
fn no_link(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(libc::ELOOP | libc::ENOTDIR) => invalid_directory(),
        _ => error,
    }
}

/// Hold a folder and every one above it.
pub(crate) fn hold_directories(path: &Path) -> io::Result<Vec<DirGuard>> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid_directory());
    }
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    ancestors.into_iter().map(DirGuard::open).collect()
}

pub(crate) fn revalidate_directories(guards: &[DirGuard]) -> io::Result<()> {
    guards.iter().try_for_each(DirGuard::revalidate)
}

/// What is still to be read from an open folder.
pub(crate) struct Listing {
    names: Names,
}

/// An open folder and the entries still to be read from it.
pub(crate) struct Frame {
    pub(crate) guard: DirGuard,
    pub(super) entries: Listing,
}

/// Why something in a folder isn't read.
pub(crate) const OTHER_DRIVE: &str = "Another drive is mounted here.";
pub(crate) const SNAPSHOT: &str = "This is a snapshot. It shares its files with others.";

pub(crate) fn inventory_error(e: &io::Error) -> &'static str {
    if e.kind() == io::ErrorKind::InvalidInput && e.raw_os_error().is_none() {
        "This is a link or a special folder that can’t be scanned safely."
    } else {
        Gap::from_io(e).reason()
    }
}

impl Listing {
    /// Like `next`, but `skip` is told about what was left out.
    pub(crate) fn next_inventory(
        &mut self,
        guard: &DirGuard,
        mut skip: impl FnMut(&Path, &'static str, Option<i32>),
    ) -> io::Result<Option<Entry>> {
        Ok(match self.next_record(guard)? {
            None => None,
            Some(Record::Entry(entry)) => Some(entry),
            Some(Record::Away(path, place, _)) => {
                let reason = match place {
                    Elsewhere::Mount(_) => OTHER_DRIVE,
                    Elsewhere::Snapshot => SNAPSHOT,
                };
                skip(&path, reason, None);
                Some(Entry::Skipped)
            }
            Some(Record::Failed(path, error)) => {
                skip(&path, inventory_error(&error), error.raw_os_error());
                Some(Entry::Skipped)
            }
        })
    }

    pub(crate) fn next(&mut self, guard: &DirGuard) -> io::Result<Option<Entry>> {
        Ok(self.next_record(guard)?.map(|record| match record {
            Record::Entry(entry) => entry,
            _ => Entry::Skipped,
        }))
    }

    pub(super) fn next_record(&mut self, guard: &DirGuard) -> io::Result<Option<Record>> {
        let Some((name, _)) = self.names.next() else {
            return self.names.error.take().map_or(Ok(None), Err);
        };
        let path = guard.path.join(OsStr::from_bytes(name.to_bytes()));
        let look = match files::look_in(guard.as_fd(), name) {
            Ok(look) => look,
            Err(error) => return Ok(Some(Record::Failed(path, error))),
        };
        Ok(Some(match look.kind() {
            Kind::File => Record::Entry(Entry::File(Listed::new(path, &look))),
            Kind::Link => Record::Entry(Entry::Link(Listed::new(path, &look))),
            Kind::Special => Record::Entry(Entry::Special(Listed::new(path, &look))),
            Kind::Folder => match away(guard, name, &look) {
                Some(place) => Record::Away(path, place, look.id().1),
                None => Record::Entry(Entry::Directory(path, look.id().1)),
            },
        }))
    }
}

/// Whether a folder is no ordinary part of the one that it is in.
fn away(guard: &DirGuard, name: &CStr, look: &Look) -> Option<Elsewhere> {
    if look.mount() != guard.mount {
        return Some(Elsewhere::Mount(look.mount()));
    }
    // Btrfs gives the files in each of its parts numbers of their own.
    let part = look.id().0 != guard.id.0;
    (part && drives::snapshot(guard.as_fd(), name)).then_some(Elsewhere::Snapshot)
}

const READ: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;

/// A folder that was found in another one. That one is still open, so this
/// needs no look at the path above, which can be longer than Linux allows.
pub(crate) struct Inside<'a> {
    pub(super) above: &'a DirGuard,
    pub(crate) path: &'a Path,
    /// The number that it was listed with.
    pub(super) number: u64,
}

impl Inside<'_> {
    /// Open the folder to read it.
    pub(crate) fn open(&self) -> io::Result<Frame> {
        let name = files::c(self.path.file_name().ok_or_else(invalid_directory)?)?;
        let folder = files::open_in(self.above.as_fd(), &name, READ).map_err(no_link)?;
        let frame = Frame::new(self.path, folder)?;
        if frame.guard.number() != self.number {
            return Err(changed_directory());
        }
        Ok(frame)
    }
}

impl Frame {
    /// Open a folder that was listed in this one.
    pub(crate) fn inside(&self, path: &Path, number: u64) -> io::Result<Self> {
        let above = &self.guard;
        Inside {
            above,
            path,
            number,
        }
        .open()
    }

    /// Open a folder to read it.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Self::new(path, files::open(path, READ).map_err(no_link)?)
    }

    fn new(path: &Path, folder: OwnedFd) -> io::Result<Self> {
        // An account can have the right to read the names in a folder, but not
        // to look at what they belong to. Looking at it this way needs both.
        let look = files::look_in(folder.as_fd(), c".")?;
        let guard = DirGuard::with(path, folder, &look)?;
        let names = files::names(guard.as_fd())?;
        Ok(Self {
            guard,
            entries: Listing { names },
        })
    }

    pub(crate) fn next_inventory(
        &mut self,
        skip: impl FnMut(&Path, &'static str, Option<i32>),
    ) -> io::Result<Option<Entry>> {
        self.entries.next_inventory(&self.guard, skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::{fs::symlink, net::UnixListener},
    };

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                crate::Core::tests_folder().join(format!("sc-list-{name}-{}", std::process::id()));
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
    fn names_alone_are_not_enough_to_read_a_folder() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("names");
        let folder = scratch.0.join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("file"), "1").unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let opened = Frame::open(&folder);
        let held = DirGuard::open(&folder);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        // Nothing is closed to an administrator.
        // SAFETY: The call has no conditions.
        if unsafe { libc::geteuid() } == 0 {
            opened.unwrap();
        } else {
            assert_eq!(
                opened.err().unwrap().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        held.unwrap();
    }

    #[test]
    fn a_folder_lists_what_is_in_it_and_follows_no_link() {
        let scratch = Scratch::new("kinds");
        let at = |name: &str| scratch.0.join(name);
        fs::create_dir(at("folder")).unwrap();
        fs::write(at("file"), [1; 5000]).unwrap();
        fs::hard_link(at("file"), at("second")).unwrap();
        // Nothing but a hole.
        fs::File::create(at("hole"))
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        // Linux keeps a short target with the link itself.
        symlink("folder", at("link")).unwrap();
        let _socket = UnixListener::bind(at("socket")).unwrap();
        let mut frame = Frame::open(&scratch.0).unwrap();
        let mut found = BTreeMap::new();
        while let Some(entry) = frame.next_inventory(|_, _, _| {}).unwrap() {
            let (path, kind, bytes, length, names) = match entry {
                Entry::Directory(path, number) => {
                    let inside = |number| Inside {
                        above: &frame.guard,
                        path: &path,
                        number,
                    };
                    let opened = inside(number).open().unwrap();
                    opened.guard.still_in(&frame.guard).unwrap();
                    assert!(inside(number + 1).open().is_err());
                    (path, "folder", 0, 0, 1)
                }
                Entry::File(file) => (file.path, "file", file.bytes, file.length, file.names),
                Entry::Link(file) => (file.path, "link", file.bytes, 0, file.names),
                Entry::Special(file) => (file.path, "special", file.bytes, 0, file.names),
                Entry::Skipped => panic!(),
            };
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            found.insert(name, (kind, bytes, length, names));
        }
        let rows: Vec<_> = found
            .iter()
            .map(|(name, row)| (name.as_str(), *row))
            .collect();
        assert_eq!(
            rows,
            [
                ("file", ("file", 8192, 5000, 2)),
                ("folder", ("folder", 0, 0, 1)),
                ("hole", ("file", 0, 1 << 30, 1)),
                ("link", ("link", 0, 0, 1)),
                ("second", ("file", 8192, 5000, 2)),
                ("socket", ("special", 0, 0, 1)),
            ]
        );
        assert!(Frame::open(&at("link")).is_err());
        assert!(DirGuard::open(&at("file")).is_err());
    }

    #[test]
    fn a_chain_of_folders_is_refused_once_one_of_them_was_replaced() {
        let scratch = Scratch::new("chain");
        let (a, b) = (scratch.0.join("one"), scratch.0.join("two"));
        fs::create_dir(&a).unwrap();
        let guards = hold_directories(&a).unwrap();
        revalidate_directories(&guards).unwrap();
        fs::rename(&a, &b).unwrap();
        fs::create_dir(&a).unwrap();
        assert!(revalidate_directories(&guards).is_err());
        fs::remove_dir(&a).unwrap();
        symlink(&b, &a).unwrap();
        assert!(revalidate_directories(&guards).is_err());
        assert!(hold_directories(&a).is_err());
        assert!(hold_directories(&scratch.0.join("two/../two")).is_err());
    }

    #[test]
    fn other_drives_are_told_apart() {
        // Linux shows its own files there, which are on no drive.
        let mut frame = Frame::open(Path::new("/")).unwrap();
        let mut away = Vec::new();
        while frame
            .next_inventory(|path, reason, _| away.push((path.to_owned(), reason)))
            .unwrap()
            .is_some()
        {}
        assert!(away.contains(&("/proc".into(), OTHER_DRIVE)));
        assert!(away.iter().all(|(path, _)| path != Path::new("/usr")));
    }
}
