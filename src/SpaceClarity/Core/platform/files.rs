//! What Rust's standard library can't ask Linux for: opening something
//! without ever going through a link, everything about a file in one call,
//! and whether another program has it open.
use std::{
    ffi::{CStr, CString, OsStr},
    fs::File,
    io::{self, Read},
    mem,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    sync::Once,
};

pub(crate) fn c(text: impl AsRef<OsStr>) -> io::Result<CString> {
    CString::new(text.as_ref().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
}

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Ask again when a signal came in between.
fn patiently<T>(mut ask: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match ask() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Open something by its full path. If any part of the path is a link, this
/// fails with `ELOOP`.
pub(crate) fn open(path: &Path, flags: libc::c_int) -> io::Result<OwnedFd> {
    let path = c(path)?;
    // SAFETY: every field of this struct may be zero.
    let mut how: libc::open_how = unsafe { mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
    patiently(|| {
        // SAFETY: the path ends with a zero, and the struct has the size given.
        let file = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                libc::AT_FDCWD,
                path.as_ptr(),
                &raw const how,
                size_of::<libc::open_how>(),
            )
        };
        if file < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new descriptor that nothing else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(file as RawFd) })
    })
}

/// Open something in a folder that is open. A link is not followed.
pub(crate) fn open_in(
    folder: BorrowedFd<'_>,
    name: &CStr,
    flags: libc::c_int,
) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    patiently(|| {
        // SAFETY: the folder is open, and the name ends with a zero.
        let file = checked(unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) })?;
        // SAFETY: a new descriptor that nothing else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(file) })
    })
}

/// Open a file in a folder that is open, and make it with this mode if the
/// flags say so.
pub(crate) fn create_in(
    folder: BorrowedFd<'_>,
    name: &CStr,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    patiently(|| {
        // SAFETY: the folder is open, and the name ends with a zero.
        let file = checked(unsafe {
            libc::openat(
                folder.as_raw_fd(),
                name.as_ptr(),
                flags,
                libc::c_uint::from(mode),
            )
        })?;
        // SAFETY: a new descriptor that nothing else owns.
        Ok(unsafe { OwnedFd::from_raw_fd(file) })
    })
}

pub(crate) fn make_folder(
    place: BorrowedFd<'_>,
    name: &CStr,
    mode: libc::mode_t,
) -> io::Result<()> {
    // SAFETY: the folder is open, and the name ends with a zero.
    checked(unsafe { libc::mkdirat(place.as_raw_fd(), name.as_ptr(), mode) }).map(drop)
}

pub(crate) fn open_folder(path: &Path) -> io::Result<OwnedFd> {
    open(path, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK)
}

/// Keep hold of something without reading it. That needs no permission for it.
pub(crate) fn hold(path: &Path) -> io::Result<OwnedFd> {
    open(path, libc::O_PATH)
}

/// Whether this is a program that the account may start.
pub(crate) fn runs(path: &Path) -> bool {
    let is_file = std::fs::metadata(path).is_ok_and(|meta| meta.is_file());
    // SAFETY: the path ends with a zero.
    is_file && c(path).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0)
}

/// What Linux can start. Names say nothing about that here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Starts {
    /// A finished program, or a library that programs load.
    Program,
    /// A text for another program, which it names in its first line.
    Script,
}

/// Whether somebody may start this file, and what it is then. One that is there
/// but can't be read could be a program.
pub(crate) fn starts(path: &Path) -> Option<Starts> {
    let first = || -> io::Result<Vec<u8>> {
        let look = look_at(path)?;
        let mut start = Vec::with_capacity(18);
        if look.kind() == Kind::File && look.mode() & 0o111 != 0 {
            let file = File::from(open(path, libc::O_RDONLY | libc::O_NONBLOCK)?);
            file.take(18).read_to_end(&mut start)?;
        }
        Ok(start)
    };
    match first() {
        Ok(start) => started(&start),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(Starts::Program),
    }
}

/// The same by what a file begins with. Object files of a compiler begin like a
/// program, but say that they aren't finished.
fn started(start: &[u8]) -> Option<Starts> {
    match start {
        [0x7f, b'E', b'L', b'F', _, order, .., a, b] if start.len() == 18 => {
            let kind = match order {
                2 => u16::from_be_bytes([*a, *b]),
                _ => u16::from_le_bytes([*a, *b]),
            };
            matches!(kind, 2 | 3).then_some(Starts::Program)
        }
        [b'#', b'!', ..] => Some(Starts::Script),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
    Link,
    /// A socket, a pipe or a device. None of them takes up space.
    Special,
}

/// What Linux says about a file, a folder or a link.
#[derive(Clone, Copy)]
pub(crate) struct Look(libc::statx);

fn nanoseconds(time: &libc::statx_timestamp) -> u64 {
    let seconds = u64::try_from(time.tv_sec).unwrap_or(0);
    seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(time.tv_nsec.into())
}

impl Look {
    pub(crate) fn kind(&self) -> Kind {
        match libc::mode_t::from(self.0.stx_mode) & libc::S_IFMT {
            libc::S_IFREG => Kind::File,
            libc::S_IFDIR => Kind::Folder,
            libc::S_IFLNK => Kind::Link,
            _ => Kind::Special,
        }
    }

    /// The number of its file system, and its own number there.
    pub(crate) fn id(&self) -> (u64, u64) {
        let device = libc::makedev(self.0.stx_dev_major, self.0.stx_dev_minor);
        (device, self.0.stx_ino)
    }

    /// Which mount it is seen through.
    pub(crate) fn mount(&self) -> u64 {
        self.0.stx_mnt_id
    }

    pub(crate) fn mode(&self) -> u32 {
        self.0.stx_mode.into()
    }

    pub(crate) fn owner(&self) -> u32 {
        self.0.stx_uid
    }

    /// Who may do what with it: its owner, its group and its permissions.
    pub(crate) fn rights(&self) -> (u32, u32, u32) {
        (self.owner(), self.0.stx_gid, self.mode() & 0o7777)
    }

    /// How many names it has.
    pub(crate) fn names(&self) -> u32 {
        self.0.stx_nlink
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.0.stx_size
    }

    /// What it takes up on the drive. Holes in a file take up nothing.
    pub(crate) fn disk(&self) -> u64 {
        self.0.stx_blocks.saturating_mul(512)
    }

    /// When its contents last changed, in nanoseconds since 1970.
    pub(crate) fn changed(&self) -> u64 {
        nanoseconds(&self.0.stx_mtime)
    }

    /// When somebody last read it, in nanoseconds since 1970. Linux only
    /// notes this about once a day.
    pub(crate) fn read(&self) -> u64 {
        nanoseconds(&self.0.stx_atime)
    }

    /// When it was made. Zero where the file system doesn't say. Linux gives
    /// the number of a deleted file to a new one soon.
    pub(crate) fn born(&self) -> u64 {
        if self.0.stx_mask & libc::STATX_BTIME == 0 {
            return 0;
        }
        nanoseconds(&self.0.stx_btime)
    }

    /// Whether an administrator has set it so that it can't be changed.
    pub(crate) fn fixed(&self) -> bool {
        let flags = (libc::STATX_ATTR_IMMUTABLE | libc::STATX_ATTR_APPEND) as u64;
        self.0.stx_attributes & flags != 0
    }

    /// Nobody may write to it, not even its owner.
    pub(crate) fn read_only(&self) -> bool {
        self.mode() & 0o222 == 0
    }
}

fn ask(folder: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<Look> {
    const WANTED: libc::c_uint = libc::STATX_BASIC_STATS | libc::STATX_BTIME | libc::STATX_MNT_ID;
    // SAFETY: every field of this struct may be zero.
    let mut found: libc::statx = unsafe { mem::zeroed() };
    let flags = flags | libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT;
    patiently(|| {
        // SAFETY: the name ends with a zero, and the struct outlives the call.
        checked(unsafe { libc::statx(folder, name.as_ptr(), flags, WANTED, &mut found) })
    })?;
    Ok(Look(found))
}

/// Look at something that is open.
pub(crate) fn look(file: impl AsFd) -> io::Result<Look> {
    ask(file.as_fd().as_raw_fd(), c"", libc::AT_EMPTY_PATH)
}

/// Look at something in a folder that is open.
pub(crate) fn look_in(folder: BorrowedFd<'_>, name: &CStr) -> io::Result<Look> {
    ask(folder.as_raw_fd(), name, 0)
}

/// Look at something by its path. A link is not followed at the end of it.
pub(crate) fn look_at(path: &Path) -> io::Result<Look> {
    ask(libc::AT_FDCWD, &c(path)?, 0)
}

/// The names in a folder.
pub(crate) struct Names {
    /// Every name, each with a zero after it.
    text: Vec<u8>,
    /// Its number, where it starts, and whether it is a link.
    items: std::vec::IntoIter<(u64, usize, bool)>,
    /// What went wrong after the last of them.
    pub(crate) error: Option<io::Error>,
}

/// Read a folder to the end. A hard disk finds what is in it fastest in the
/// order of the numbers, so that is how the names come back.
pub(crate) fn names(folder: BorrowedFd<'_>) -> io::Result<Names> {
    /// Where the length, the type and the name are in a record.
    const LENGTH: usize = 16;
    const TYPE: usize = 18;
    const NAME: usize = 19;
    #[repr(align(8))]
    struct Room([u8; 64 * 1024]);
    let mut room = Box::new(Room([0; 64 * 1024]));
    let (mut text, mut items, mut error) = (Vec::new(), Vec::new(), None);
    loop {
        let read = patiently(|| {
            // SAFETY: the folder is open, and the call writes no more than the size given.
            let read = unsafe {
                libc::syscall(
                    libc::SYS_getdents64,
                    folder.as_raw_fd(),
                    room.0.as_mut_ptr(),
                    room.0.len(),
                )
            };
            usize::try_from(read).map_err(|_| io::Error::last_os_error())
        });
        let mut records = match read {
            Ok(0) => break,
            Ok(length) => &room.0[..length],
            Err(e) if items.is_empty() => return Err(e),
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        while records.len() > NAME {
            let length = usize::from(u16::from_ne_bytes([records[LENGTH], records[LENGTH + 1]]));
            if length <= NAME || length > records.len() {
                break;
            }
            let (record, rest) = records.split_at(length);
            records = rest;
            let name = record[NAME..].split(|&byte| byte == 0).next();
            let name = name.unwrap_or_default();
            if matches!(name, b"" | b"." | b"..") {
                continue;
            }
            let number = u64::from_ne_bytes(record[..8].try_into().unwrap());
            items.push((number, text.len(), record[TYPE] == libc::DT_LNK));
            text.extend_from_slice(name);
            text.push(0);
        }
    }
    items.sort_unstable();
    Ok(Names {
        text,
        items: items.into_iter(),
        error,
    })
}

impl Names {
    /// The next name, and whether it is a link.
    pub(crate) fn next(&mut self) -> Option<(&CStr, bool)> {
        let (_, start, link) = self.items.next()?;
        let name = CStr::from_bytes_until_nul(&self.text[start..]).ok()?;
        Some((name, link))
    }
}

/// Give something another name, and never replace anything.
pub(crate) fn rename_new(
    from: BorrowedFd<'_>,
    old: &CStr,
    to: BorrowedFd<'_>,
    new: &CStr,
) -> io::Result<()> {
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    let (old, new) = (old.as_ptr(), new.as_ptr());
    // SAFETY: both folders are open, and both names end with a zero.
    let renamed = checked(unsafe { libc::renameat2(from, old, to, new, libc::RENAME_NOREPLACE) });
    let Err(error) = renamed else { return Ok(()) };
    if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
        return Err(error);
    }
    // Some file systems can't do that in one step. A second name for a file
    // never replaces anything either. Folders can't have one.
    // SAFETY: as above.
    if checked(unsafe { libc::linkat(from, old, to, new, 0) }).is_ok() {
        // SAFETY: as above.
        return checked(unsafe { libc::unlinkat(from, old, 0) }).map(drop);
    }
    // SAFETY: as above, and the struct outlives the call.
    let mut there: libc::stat = unsafe { mem::zeroed() };
    let taken = unsafe { libc::fstatat(to, new, &mut there, libc::AT_SYMLINK_NOFOLLOW) } == 0;
    if taken {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    // SAFETY: as above.
    checked(unsafe { libc::renameat(from, old, to, new) }).map(drop)
}

/// Take a name out of a folder. Linux only does that for an empty folder.
pub(crate) fn remove(folder: BorrowedFd<'_>, name: &CStr, is_folder: bool) -> io::Result<()> {
    let flags = if is_folder { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: the folder is open, and the name ends with a zero.
    checked(unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), flags) }).map(drop)
}

/// Give the owner of an open folder the right to change what is in it.
pub(crate) fn allow_changes(folder: BorrowedFd<'_>) -> io::Result<()> {
    let mode = look(folder)?.mode() & 0o7777;
    // SAFETY: the folder is open.
    checked(unsafe { libc::fchmod(folder.as_raw_fd(), mode | 0o700) }).map(drop)
}

/// The same for a folder that can't be opened without it.
pub(crate) fn allow_changes_in(place: BorrowedFd<'_>, name: &CStr) -> io::Result<()> {
    allow_changes_by_path(open_in(place, name, libc::O_PATH | libc::O_DIRECTORY)?.as_fd())
}

/// The same for a folder that is only held, and not open.
pub(crate) fn allow_changes_by_path(held: BorrowedFd<'_>) -> io::Result<()> {
    let mode = look(held)?.mode() & 0o7777 | 0o700;
    // This name always leads to what is held, whatever has its old name now.
    let path = c(format!("/proc/self/fd/{}", held.as_raw_fd()))?;
    // SAFETY: the path ends with a zero.
    checked(unsafe { libc::chmod(path.as_ptr(), mode) }).map(drop)
}

/// Whether this account may write to a file that it finds under this name.
pub(crate) fn may_write_in(folder: BorrowedFd<'_>, name: &CStr) -> io::Result<bool> {
    let flags = libc::AT_EACCESS | libc::AT_SYMLINK_NOFOLLOW;
    // SAFETY: the name ends with a zero, and the folder is open.
    match checked(unsafe { libc::faccessat(folder.as_raw_fd(), name.as_ptr(), libc::W_OK, flags) })
    {
        Ok(_) => Ok(true),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EACCES | libc::EPERM | libc::EROFS)
            ) =>
        {
            Ok(false)
        }
        // It is running, which doesn't say anything about the rights.
        Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => Ok(true),
        Err(e) => Err(e),
    }
}

/// How a file has to be left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Peace {
    /// No other program has it open.
    Unused,
    /// No other program is writing to it.
    Unwritten,
}

/// Have Linux hold off every other program that wants to use the file, until
/// it is closed here. False if one has it open already. `None` where the file
/// system can't do that.
pub(crate) fn keep_to_oneself(file: &File, peace: Peace) -> io::Result<Option<bool>> {
    static DEAF: Once = Once::new();
    // Linux sends this signal when another program wants the file, and it
    // ends a program that does nothing about it.
    // SAFETY: ignoring a signal has no conditions.
    DEAF.call_once(|| unsafe {
        libc::signal(libc::SIGIO, libc::SIG_IGN);
    });
    let lease = match peace {
        Peace::Unused => libc::F_WRLCK,
        Peace::Unwritten => libc::F_RDLCK,
    };
    // SAFETY: the file is open.
    match checked(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, lease) }) {
        Ok(_) => Ok(Some(true)),
        Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => Ok(Some(false)),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOLCK | libc::ENOTTY)
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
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
                crate::Core::tests_folder().join(format!("sc-files-{name}-{}", std::process::id()));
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
    fn a_program_is_known_by_what_it_begins_with() {
        let scratch = Scratch::new("starts");
        let file = scratch.0.join("tool");
        let elf = |order: u8, kind: [u8; 2]| {
            let mut start = b"\x7fELF\x02".to_vec();
            start.push(order);
            start.resize(16, 0);
            [&start[..], &kind, b"more"].concat()
        };
        for (text, expected) in [
            (elf(1, [2, 0]), Some(Starts::Program)),
            (elf(1, [3, 0]), Some(Starts::Program)),
            (elf(2, [0, 3]), Some(Starts::Program)),
            // What a compiler leaves for the linker.
            (elf(1, [1, 0]), None),
            (elf(1, [0, 3]), None),
            (b"\x7fELF\x02\x01".to_vec(), None),
            (b"#!/bin/sh\n".to_vec(), Some(Starts::Script)),
            (b"text".to_vec(), None),
            (Vec::new(), None),
        ] {
            fs::write(&file, &text).unwrap();
            let allow = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode));
            allow(0o755).unwrap();
            assert_eq!(starts(&file), expected, "{text:?}");
            allow(0o644).unwrap();
            assert_eq!(starts(&file), None);
        }
        assert_eq!(starts(&scratch.0), None);
        assert_eq!(starts(&scratch.0.join("gone")), None);
    }

    #[test]
    fn nothing_is_opened_through_a_link() {
        let scratch = Scratch::new("links");
        let real = scratch.0.join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("file"), "text").unwrap();
        symlink(&real, scratch.0.join("link")).unwrap();
        symlink(real.join("file"), real.join("alias")).unwrap();
        assert!(open(&real.join("file"), libc::O_RDONLY).is_ok());
        for path in ["link", "link/file", "real/alias"] {
            for result in [
                open(&scratch.0.join(path), libc::O_RDONLY).map(drop),
                hold(&scratch.0.join(path)).map(drop),
            ] {
                assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::ELOOP));
            }
        }
        let folder = open_folder(&real).unwrap();
        let alias = open_in(folder.as_fd(), c"alias", libc::O_RDONLY);
        assert_eq!(alias.unwrap_err().raw_os_error(), Some(libc::ELOOP));
        assert_eq!(
            look_in(folder.as_fd(), c"alias").unwrap().kind(),
            Kind::Link
        );
    }

    #[test]
    fn a_look_agrees_with_the_standard_library() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let scratch = Scratch::new("look");
        let path = scratch.0.join("file");
        fs::write(&path, [7; 10_000]).unwrap();
        fs::hard_link(&path, scratch.0.join("second")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o440)).unwrap();
        let meta = fs::metadata(&path).unwrap();
        for look in [
            look_at(&path).unwrap(),
            look(File::open(&path).unwrap()).unwrap(),
        ] {
            assert_eq!(look.kind(), Kind::File);
            assert_eq!(look.id(), (meta.dev(), meta.ino()));
            assert_eq!((look.bytes(), look.disk()), (10_000, meta.blocks() * 512));
            assert_eq!((look.names(), look.owner()), (2, meta.uid()));
            let changed = meta.mtime() as u64 * 1_000_000_000 + meta.mtime_nsec() as u64;
            assert_eq!(look.changed(), changed);
            assert!(look.read_only() && !look.fixed());
        }
        assert_eq!(look_at(&scratch.0).unwrap().kind(), Kind::Folder);
        let missing = look_at(&scratch.0.join("missing"));
        assert_eq!(missing.err().unwrap().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_folder_is_read_to_the_end() {
        let scratch = Scratch::new("names");
        // More than one call to Linux returns, with names of every length.
        let long = "é".repeat(100);
        for number in 0..1_500 {
            fs::write(scratch.0.join(format!("{number} {long}")), "").unwrap();
        }
        symlink("nowhere", scratch.0.join("link")).unwrap();
        let folder = open_folder(&scratch.0).unwrap();
        let mut names = names(folder.as_fd()).unwrap();
        let (mut count, mut links) = (0, 0);
        while let Some((name, link)) = names.next() {
            assert!(
                scratch
                    .0
                    .join(OsStr::from_bytes(name.to_bytes()))
                    .is_symlink()
                    == link
            );
            count += 1;
            links += usize::from(link);
        }
        assert_eq!((count, links), (1_501, 1));
        assert!(names.error.is_none());
    }

    #[test]
    fn a_new_name_never_replaces_anything() {
        let scratch = Scratch::new("rename");
        for name in ["one", "two"] {
            fs::write(scratch.0.join(name), name).unwrap();
        }
        let folder = open_folder(&scratch.0).unwrap();
        let folder = folder.as_fd();
        let taken = rename_new(folder, c"one", folder, c"two").unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
        rename_new(folder, c"one", folder, c"three").unwrap();
        assert_eq!(fs::read_to_string(scratch.0.join("three")).unwrap(), "one");
        assert_eq!(fs::read_to_string(scratch.0.join("two")).unwrap(), "two");
        remove(folder, c"three", false).unwrap();
        fs::create_dir(scratch.0.join("folder")).unwrap();
        fs::write(scratch.0.join("folder/inside"), "").unwrap();
        assert!(remove(folder, c"folder", true).is_err());
        fs::remove_file(scratch.0.join("folder/inside")).unwrap();
        remove(folder, c"folder", true).unwrap();
        assert!(!scratch.0.join("folder").exists());
    }

    #[test]
    fn a_file_that_is_open_elsewhere_is_in_use() {
        let scratch = Scratch::new("lease");
        let path = scratch.0.join("file");
        fs::write(&path, "text").unwrap();
        let ask = |peace| keep_to_oneself(&File::open(&path).unwrap(), peace).unwrap();
        if ask(Peace::Unused).is_none() {
            return; // This file system can't tell.
        }
        assert_eq!(ask(Peace::Unused), Some(true));
        let reader = File::open(&path).unwrap();
        assert_eq!(ask(Peace::Unused), Some(false));
        assert_eq!(ask(Peace::Unwritten), Some(true));
        drop(reader);
        let writer = File::options().append(true).open(&path).unwrap();
        assert_eq!(ask(Peace::Unused), Some(false));
        assert_eq!(ask(Peace::Unwritten), Some(false));
        drop(writer);
        assert_eq!(ask(Peace::Unused), Some(true));
    }
}
