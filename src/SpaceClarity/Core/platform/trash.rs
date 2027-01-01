//! The Trash, as every Linux desktop keeps it. Each account has one in its home
//! folder and one on every other drive. What is in it has a small file beside
//! it that says where it came from, so a file manager can put it back.
use super::{clear, desktop, drives, files, owner};
use crate::Core::threads::{self, Lanes, Medium};
use chrono::{DateTime, Local, NaiveDateTime};
use std::{
    collections::HashMap,
    ffi::{CStr, CString, OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::{OsStrExt, OsStringExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// What is in the Trash. The texts are for display only and never lead to
/// anything that is deleted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrashItem {
    /// Which Trash it is in, its name there and its number on the drive. Only
    /// used to tell whether it is still the same.
    pub identity: Vec<u8>,
    pub name: String,
    /// Empty if nothing says where it was.
    pub original_folder: String,
    /// What it takes up on the drive.
    pub bytes: Option<u64>,
    pub folder: Option<bool>,
}

impl TrashItem {
    /// Only an item whose type is known can be chosen for permanent
    /// deletion, so a folder is never removed as if it were a file.
    pub fn selectable(&self) -> bool {
        self.folder.is_some()
    }
}

/// What became of the chosen items, in their order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrashStatus {
    Removed,
    Retained,
    Unverified,
}

#[derive(Debug)]
pub struct TrashRemoval {
    pub bytes: u64,
    pub states: Vec<TrashStatus>,
}

const MARK: &str = ".trashinfo";

/// One Trash, with its two folders open.
struct Trash {
    path: PathBuf,
    /// What the paths in it begin from. The one in the home folder has full
    /// paths.
    top: Option<PathBuf>,
    files: OwnedFd,
    info: OwnedFd,
}

/// Open a folder that only this account may change, and make it if `make` says
/// so.
fn own_folder(place: BorrowedFd<'_>, name: &CStr, make: bool) -> io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;
    let open = || files::open_in(place, name, flags);
    let folder = match open() {
        Err(error) if make && error.kind() == io::ErrorKind::NotFound => {
            files::make_folder(place, name, 0o700)?;
            open()?
        }
        result => result?,
    };
    if files::look(&folder)?.owner() != owner::own_account() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Another account owns this folder.",
        ));
    }
    Ok(folder)
}

impl Trash {
    fn open(path: PathBuf, top: Option<PathBuf>, folder: &OwnedFd, make: bool) -> io::Result<Self> {
        Ok(Self {
            files: own_folder(folder.as_fd(), c"files", make)?,
            info: own_folder(folder.as_fd(), c"info", make)?,
            path,
            top,
        })
    }

    /// The Trash in the home folder.
    fn of_home(make: bool) -> io::Result<Self> {
        let data = desktop::Folders::find()?.data;
        if make {
            std::fs::create_dir_all(&data)?;
        }
        Self::in_data(&data, make)
    }

    fn in_data(data: &Path, make: bool) -> io::Result<Self> {
        let folder = own_folder(files::open_folder(data)?.as_fd(), c"Trash", make)?;
        Self::open(data.join("Trash"), None, &folder, make)
    }

    /// The Trash at the top of a drive. An administrator can have made one
    /// for everybody, in which each account has a folder.
    fn of_drive(top: &Path, make: bool) -> io::Result<Self> {
        let account = owner::own_account();
        let place = files::open_folder(top)?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;
        if let Ok(shared) = files::open_in(place.as_fd(), c".Trash", flags)
            // Without this mark, accounts could take away each other's files.
            && files::look(&shared)?.mode() & libc::S_ISVTX != 0
        {
            let name = files::c(account.to_string())?;
            if let Ok(folder) = own_folder(shared.as_fd(), &name, make) {
                let path = top.join(".Trash").join(account.to_string());
                return Self::open(path, Some(top.to_owned()), &folder, make);
            }
        }
        let name = format!(".Trash-{account}");
        let folder = own_folder(place.as_fd(), &files::c(&name)?, make)?;
        Self::open(top.join(name), Some(top.to_owned()), &folder, make)
    }

    /// Every Trash of this account that is there.
    fn all() -> Vec<Self> {
        let home = Self::of_home(false).ok();
        // Any place where a drive is mounted can have one.
        let mounts = drives::mounts();
        let places = mounts
            .iter()
            .filter(|mount| drives::is_drive(mount) && !mount.read_only);
        let mut found: Vec<Self> = home.into_iter().collect();
        for place in places {
            let Ok(trash) = Self::of_drive(&place.place, false) else {
                continue;
            };
            let number = |trash: &Self| files::look(&trash.files).map(|look| look.id()).ok();
            // The same one can be seen in two places.
            if found.iter().all(|other| number(other) != number(&trash)) {
                found.push(trash);
            }
        }
        found
    }
}

/// What the small file beside an item says.
#[derive(Debug, Default, PartialEq, Eq)]
struct Origin {
    path: Option<PathBuf>,
    deleted: Option<NaiveDateTime>,
}

fn decoded(text: &str) -> Option<OsString> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, next)) = rest.split_first() {
        rest = next;
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let code = std::str::from_utf8(next.get(..2)?).ok()?;
        out.push(u8::from_str_radix(code, 16).ok()?);
        rest = &next[2..];
    }
    Some(OsString::from_vec(out))
}

impl Origin {
    fn parse(text: &str) -> Self {
        let mut origin = Self::default();
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("[Trash Info]") {
            return origin;
        }
        for line in lines.take_while(|line| !line.starts_with('[')) {
            // The first one counts if there are two.
            match line.split_once('=') {
                Some(("Path", path)) if origin.path.is_none() => {
                    origin.path = decoded(path).map(PathBuf::from);
                }
                Some(("DeletionDate", date)) if origin.deleted.is_none() => {
                    let date = date.trim();
                    origin.deleted = NaiveDateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S").ok();
                }
                _ => {}
            }
        }
        origin
    }

    fn text(path: &Path, now: DateTime<Local>) -> String {
        let path = desktop::encoded(path.as_os_str());
        let date = now.format("%Y-%m-%dT%H:%M:%S");
        format!("[Trash Info]\nPath={path}\nDeletionDate={date}\n")
    }
}

/// An item that is there now.
struct Live {
    trash: usize,
    name: CString,
    item: TrashItem,
}

fn stopped(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

/// What a folder takes up on the drive, with everything in it.
fn folder_size(place: BorrowedFd<'_>, name: &CStr, stop: &AtomicBool) -> io::Result<u64> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;
    let mut total = 0u64;
    let mut open = vec![files::open_in(place, name, flags)?];
    let mount = files::look(&open[0])?.mount();
    let mut linked = HashMap::new();
    while let Some(folder) = open.pop() {
        stopped(stop)?;
        let mut names = files::names(folder.as_fd())?;
        while let Some((name, _)) = names.next() {
            let look = files::look_in(folder.as_fd(), name)?;
            if look.kind() == files::Kind::Folder {
                if look.mount() == mount {
                    open.push(files::open_in(folder.as_fd(), name, flags)?);
                }
                continue;
            }
            // A file with several names takes up its space once.
            if look.names() < 2 || linked.insert(look.id(), ()).is_none() {
                total = total.saturating_add(look.disk());
            }
        }
        if let Some(error) = names.error {
            return Err(error);
        }
    }
    Ok(total)
}

/// What tells an item from any other, also if it has the same name.
fn identity(trash: &Trash, name: &CStr, look: &files::Look) -> Vec<u8> {
    let (device, number) = look.id();
    // The small file changes when something else gets this name.
    let noted = marked(name).and_then(|name| files::look_in(trash.info.as_fd(), &name));
    let noted = noted.map_or(0, |look| look.changed());
    let mut out = trash.path.as_os_str().as_bytes().to_vec();
    out.push(0);
    out.extend(name.to_bytes_with_nul());
    for part in [device, number, look.born(), look.changed(), noted] {
        out.extend(part.to_le_bytes());
    }
    out
}

/// The small file beside an item. One that is too large isn't one.
fn read_origin(trash: &Trash, name: &CStr) -> io::Result<String> {
    const MOST: u64 = 64 * 1024;
    let flags = libc::O_RDONLY | libc::O_NONBLOCK;
    let file = files::open_in(trash.info.as_fd(), &marked(name)?, flags)?;
    let look = files::look(&file)?;
    if look.kind() != files::Kind::File || look.bytes() > MOST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = Vec::new();
    File::from(file).take(MOST).read_to_end(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn marked(name: &CStr) -> io::Result<CString> {
    let mut name = name.to_bytes().to_vec();
    name.extend(MARK.as_bytes());
    Ok(CString::new(name)?)
}

fn look_at_item(
    all: &[Trash],
    (index, name): &(usize, CString),
    stop: &AtomicBool,
) -> io::Result<Live> {
    stopped(stop)?;
    let trash = &all[*index];
    let look = files::look_in(trash.files.as_fd(), name)?;
    let text = read_origin(trash, name).unwrap_or_default();
    let origin = Origin::parse(&text);
    let is_folder = look.kind() == files::Kind::Folder;
    let bytes = if is_folder {
        match folder_size(trash.files.as_fd(), name, stop) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            result => result.ok(),
        }
    } else {
        Some(look.disk())
    };
    let here = Path::new(OsStr::from_bytes(name.to_bytes())).to_owned();
    let path = origin.path.map(|path| match &trash.top {
        Some(top) if path.is_relative() => top.join(path),
        _ => path,
    });
    let folder = path.as_deref().and_then(Path::parent);
    let called = path.as_deref().and_then(Path::file_name);
    let text = |name: &OsStr| name.to_string_lossy().into_owned();
    Ok(Live {
        item: TrashItem {
            identity: identity(trash, name, &look),
            name: text(called.unwrap_or(here.as_os_str())),
            original_folder: folder
                .map(|folder| text(folder.as_os_str()))
                .unwrap_or_default(),
            bytes,
            folder: Some(is_folder),
        },
        trash: *index,
        name: name.clone(),
    })
}

fn read(all: &[Trash], stop: &AtomicBool) -> io::Result<Vec<Live>> {
    let mut found = Vec::new();
    for (index, trash) in all.iter().enumerate() {
        let mut names = files::names(trash.files.as_fd())?;
        while let Some((name, _)) = names.next() {
            found.push((index, name.to_owned()));
        }
        if let Some(error) = names.error {
            return Err(error);
        }
    }
    let mut lanes = Lanes::default();
    let places: Vec<_> = all.iter().map(|trash| lanes.drive(&trash.path)).collect();
    let look = |index: usize| look_at_item(all, &found[index], stop);
    let results = threads::map_lanes(lanes.media, found.len(), |i| places[found[i].0], look);
    stopped(stop)?;
    let mut items = Vec::with_capacity(results.len());
    for result in results {
        match result {
            Ok(item) => items.push(item),
            // Somebody took it out in the meantime.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    items.sort_by(|a, b| (a.trash, &a.name).cmp(&(b.trash, &b.name)));
    Ok(items)
}

/// Everything in the Trash, with its size and number of items.
pub fn trash_items(stop: &AtomicBool) -> io::Result<(Vec<TrashItem>, (u64, u64))> {
    Ok(listed(read(&Trash::all(), stop)?))
}

fn listed(items: Vec<Live>) -> (Vec<TrashItem>, (u64, u64)) {
    let items: Vec<_> = items.into_iter().map(|live| live.item).collect();
    let bytes = items.iter().filter_map(|item| item.bytes);
    let totals = (bytes.fold(0, u64::saturating_add), items.len() as u64);
    (items, totals)
}

/// Delete the chosen items for good. If any of them isn't there as it was
/// shown, nothing is deleted. A request to stop counts before each item.
pub fn delete_trash_items(chosen: &[TrashItem], stop: &AtomicBool) -> io::Result<TrashRemoval> {
    delete_from(&Trash::all(), chosen, stop)
}

fn delete_from(all: &[Trash], chosen: &[TrashItem], stop: &AtomicBool) -> io::Result<TrashRemoval> {
    let changed = || io::Error::other("The Trash changed. Reopen it and review your selection.");
    if chosen.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let there = read(all, stop)?;
    let known: HashMap<&[u8], &Live> = there
        .iter()
        .map(|live| (live.item.identity.as_slice(), live))
        .collect();
    let same = |item: &TrashItem| {
        let live = known.get(item.identity.as_slice()).copied();
        live.filter(|live| live.item == *item && item.selectable())
    };
    let wanted: Vec<&Live> = chosen
        .iter()
        .map(same)
        .collect::<Option<_>>()
        .ok_or_else(changed)?;
    let media: Vec<_> = all.iter().map(|trash| Medium::of(&trash.path)).collect();
    let mut removal = TrashRemoval {
        bytes: 0,
        states: Vec::with_capacity(chosen.len()),
    };
    for live in wanted {
        if stop.load(Ordering::Relaxed) {
            if removal.states.is_empty() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            removal.states.push(TrashStatus::Retained);
            continue;
        }
        let trash = &all[live.trash];
        let place = trash.files.as_fd();
        removal.states.push(
            match clear::remove_all(place, &live.name, media[live.trash]) {
                Ok(()) => {
                    removal.bytes = removal.bytes.saturating_add(live.item.bytes.unwrap_or(0));
                    forget(trash, &live.name);
                    TrashStatus::Removed
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => TrashStatus::Unverified,
                Err(_) => match files::look_in(place, &live.name) {
                    Ok(_) => TrashStatus::Retained,
                    Err(_) => TrashStatus::Unverified,
                },
            },
        );
    }
    Ok(removal)
}

/// Remove what is noted about an item that is gone.
fn forget(trash: &Trash, name: &CStr) {
    if let Ok(name) = marked(name) {
        let _ = files::remove(trash.info.as_fd(), &name, false);
    }
}

/// The name of something in the Trash, and another one each time if it is
/// taken. The name of its small file has to fit too.
fn name_there(name: &OsStr, attempt: u32) -> Vec<u8> {
    const LONGEST: usize = 255;
    let name = name.as_bytes();
    // A name can begin with a dot and have no ending.
    let dot = name
        .iter()
        .rposition(|&byte| byte == b'.')
        .filter(|&dot| dot > 0);
    let (stem, ending) = name.split_at(dot.unwrap_or(name.len()));
    let ending = if ending.len() > 32 { b"" } else { ending };
    let number = match attempt {
        0 => String::new(),
        _ => format!(".{}", attempt + 1),
    };
    let room = LONGEST - MARK.len() - number.len() - ending.len();
    let mut stem = &stem[..stem.len().min(room)];
    // Never cut a letter in half.
    if let Err(error) = std::str::from_utf8(stem)
        && error.error_len().is_none()
    {
        stem = &stem[..error.valid_up_to()];
    }
    [stem, number.as_bytes(), ending].concat()
}

/// Move whatever has this path to the Trash.
pub(crate) fn put_path(path: &Path) -> io::Result<()> {
    let held = files::open(path, libc::O_PATH | libc::O_NOFOLLOW)?;
    put(path, &held, || true)
}

/// Move something to the Trash. `held` is open, and it has to be what has this
/// path. `check` is asked right before the move.
pub(crate) fn put(path: &Path, held: &impl AsFd, check: impl FnOnce() -> bool) -> io::Result<()> {
    put_with(path, held, check, &|make| Trash::of_home(make))
}

fn put_with(
    path: &Path,
    held: &impl AsFd,
    check: impl FnOnce() -> bool,
    home: &dyn Fn(bool) -> io::Result<Trash>,
) -> io::Result<()> {
    let changed = || io::Error::new(io::ErrorKind::InvalidData, "This item changed.");
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let folder = files::open(folder, libc::O_PATH | libc::O_DIRECTORY)?;
    let here = files::c(name)?;
    let expected = files::look(held)?;
    let same = |look: &files::Look| look.id() == expected.id() && look.born() == expected.born();
    if !same(&files::look_in(folder.as_fd(), &here)?) {
        return Err(changed());
    }
    if expected.fixed() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // A move is only possible on the same drive. Copying a file to another
    // one would fill that one up instead.
    let mut check = Some(check);
    let on_drive = || {
        let mounts = drives::mounts();
        let mount = mounts.iter().find(|mount| mount.id == expected.mount());
        let mount = mount.filter(|mount| drives::is_drive(mount));
        let top = mount.map(|mount| mount.place.clone());
        Trash::of_drive(&top.ok_or(io::ErrorKind::NotFound)?, true)
    };
    let places: [&dyn Fn() -> io::Result<Trash>; 2] = [&|| home(true), &on_drive];
    for open in places {
        let Ok(trash) = open() else { continue };
        if files::look(&trash.files)?.id().0 != files::look(&folder)?.id().0 {
            continue;
        }
        let from = match &trash.top {
            Some(top) => path.strip_prefix(top).unwrap_or(path),
            None => path,
        };
        let (there, mark) = note(&trash, name, from)?;
        if let Some(check) = check.take()
            && !check()
        {
            let _ = files::remove(trash.info.as_fd(), &mark, false);
            return Err(changed());
        }
        let moved = files::rename_new(folder.as_fd(), &here, trash.files.as_fd(), &there);
        if let Err(error) = moved {
            let _ = files::remove(trash.info.as_fd(), &mark, false);
            if error.kind() == io::ErrorKind::CrossesDevices {
                continue;
            }
            return Err(error);
        }
        let arrived = files::look_in(trash.files.as_fd(), &there);
        if !arrived.is_ok_and(|look| same(&look)) {
            // Something else had the name for a moment. Put it back.
            let back = files::rename_new(trash.files.as_fd(), &there, folder.as_fd(), &here);
            if back.is_ok() {
                let _ = files::remove(trash.info.as_fd(), &mark, false);
            }
            return Err(changed());
        }
        return Ok(());
    }
    Err(super::no_trash_error())
}

/// Write down where something comes from, under a name that nothing in the
/// Trash has. Returns its name there, and that of the small file.
fn note(trash: &Trash, name: &OsStr, from: &Path) -> io::Result<(CString, CString)> {
    let text = Origin::text(from, Local::now());
    for attempt in 0..100_000 {
        let there = CString::new(name_there(name, attempt))?;
        let mark = marked(&there)?;
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let file = match files::create_in(trash.info.as_fd(), &mark, flags, 0o600) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        };
        // Something can be in there without a note about it.
        if files::look_in(trash.files.as_fd(), &there).is_ok() {
            let _ = files::remove(trash.info.as_fd(), &mark, false);
            continue;
        }
        let mut file = File::from(file);
        if let Err(error) = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_data())
        {
            let _ = files::remove(trash.info.as_fd(), &mark, false);
            return Err(error);
        }
        return Ok((there, mark));
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                crate::Core::tests_folder().join(format!("sc-trash-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("data")).unwrap();
            fs::create_dir(path.join("own")).unwrap();
            Self(path.canonicalize().unwrap())
        }
        fn home(&self) -> Trash {
            Trash::in_data(&self.0.join("data"), true).unwrap()
        }
        fn put(&self, name: &str) -> io::Result<()> {
            self.put_if(name, || true)
        }
        fn put_if(&self, name: &str, check: impl FnOnce() -> bool) -> io::Result<()> {
            let path = self.0.join("own").join(name);
            let held = files::hold(&path)?;
            let data = self.0.join("data");
            put_with(&path, &held, check, &|make| Trash::in_data(&data, make))
        }
        fn items(&self) -> Vec<TrashItem> {
            let stop = AtomicBool::new(false);
            listed(read(&[self.home()], &stop).unwrap()).0
        }
        fn delete(&self, items: &[TrashItem]) -> io::Result<TrashRemoval> {
            delete_from(&[self.home()], items, &AtomicBool::new(false))
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn notes_about_items_are_read_as_every_desktop_writes_them() {
        let text = "[Trash Info]\nPath=/home/ann/%C3%89t%C3%A9%20100%25.txt\n\
                    DeletionDate=2026-12-31T19:38:00\nPath=/second\n";
        let origin = Origin::parse(text);
        assert_eq!(origin.path, Some("/home/ann/Été 100%.txt".into()));
        assert_eq!(origin.deleted.unwrap().to_string(), "2026-12-31 19:38:00");
        assert_eq!(Origin::parse("Path=/no/heading"), Origin::default());
        let bad = Origin::parse("[Trash Info]\nPath=/a%2\nDeletionDate=yesterday\n");
        assert_eq!(bad, Origin::default());
        let path = Path::new("/a b/ü.txt");
        let text = Origin::text(path, Local::now());
        assert_eq!(Origin::parse(&text).path.as_deref(), Some(path));
    }

    #[test]
    fn names_in_the_trash_stay_apart_and_short_enough() {
        let name =
            |name: &str, attempt| String::from_utf8(name_there(OsStr::new(name), attempt)).unwrap();
        assert_eq!(name("report.pdf", 0), "report.pdf");
        assert_eq!(name("report.pdf", 1), "report.2.pdf");
        assert_eq!(name(".bashrc", 1), ".bashrc.2");
        assert_eq!(name("folder", 2), "folder.3");
        let long = format!("{}.pdf", "é".repeat(125));
        for attempt in [0, 1, 12_345] {
            let there = name(&long, attempt);
            assert!(there.len() + MARK.len() <= 255, "{}", there.len());
            assert!(there.ends_with(".pdf"));
        }
    }

    #[test]
    fn files_and_folders_go_to_the_trash_and_leave_it_for_good() {
        let scratch = Scratch::new("round");
        let own = scratch.0.join("own");
        fs::write(own.join("a.txt"), [1; 9000]).unwrap();
        fs::create_dir_all(own.join("folder/inside")).unwrap();
        fs::write(own.join("folder/inside/b"), [2; 5000]).unwrap();
        symlink("/usr", own.join("folder/link")).unwrap();
        scratch.put("a.txt").unwrap();
        scratch.put("folder").unwrap();
        // The same name once more.
        fs::write(own.join("a.txt"), "second").unwrap();
        scratch.put("a.txt").unwrap();
        assert!(fs::read_dir(&own).unwrap().next().is_none());
        let items = scratch.items();
        let names: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.folder)).collect();
        assert_eq!(
            names,
            [
                ("a.txt", Some(false)),
                ("a.txt", Some(false)),
                ("folder", Some(true))
            ]
        );
        assert!(
            items
                .iter()
                .all(|item| Path::new(&item.original_folder) == own)
        );
        assert!(items[2].bytes.unwrap() >= 5000);
        // Only what was chosen goes.
        let removal = scratch.delete(&items[1..]).unwrap();
        assert_eq!(removal.states, [TrashStatus::Removed; 2]);
        assert_eq!(
            removal.bytes,
            items[1].bytes.unwrap() + items[2].bytes.unwrap()
        );
        assert_eq!(scratch.items(), items[..1]);
        let notes = fs::read_dir(scratch.0.join("data/Trash/info"))
            .unwrap()
            .count();
        assert_eq!(notes, 1);
        assert!(Path::new("/usr/bin").exists());
    }

    #[test]
    fn nothing_is_deleted_if_the_trash_changed() {
        let scratch = Scratch::new("changed");
        for name in ["one", "two"] {
            fs::write(scratch.0.join("own").join(name), name).unwrap();
            scratch.put(name).unwrap();
        }
        let items = scratch.items();
        fs::remove_file(scratch.0.join("data/Trash/files/two")).unwrap();
        fs::write(scratch.0.join("data/Trash/files/two"), "another file").unwrap();
        let error = scratch.delete(&items).unwrap_err();
        assert!(error.to_string().starts_with("The Trash changed"));
        assert_eq!(scratch.items().len(), 2);
        assert!(scratch.delete(&[]).is_err());
        let stop = AtomicBool::new(true);
        let stopped = delete_from(&[scratch.home()], &items[..1], &stop).unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn only_what_was_checked_moves() {
        let scratch = Scratch::new("checked");
        let path = scratch.0.join("own/file");
        fs::write(&path, "first").unwrap();
        // Somebody says no at the last moment.
        assert!(scratch.put_if("file", || false).is_err());
        assert!(path.exists() && scratch.items().is_empty());
        // Another file takes the place of the one that is held.
        let held = files::hold(&path).unwrap();
        fs::write(scratch.0.join("own/other"), "second").unwrap();
        fs::rename(scratch.0.join("own/other"), &path).unwrap();
        let data = scratch.0.join("data");
        let result = put_with(&path, &held, || true, &|make| Trash::in_data(&data, make));
        assert!(result.is_err() && path.exists());
        // The same while the last check runs.
        fs::write(scratch.0.join("own/other"), "third").unwrap();
        let own = scratch.0.join("own");
        let result = scratch.put_if("file", || {
            fs::rename(own.join("other"), own.join("file")).unwrap();
            true
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "third");
        assert!(scratch.items().is_empty());
        let notes = fs::read_dir(data.join("Trash/info")).unwrap().count();
        assert_eq!(notes, 0);
    }

    #[test]
    fn a_link_in_place_of_the_trash_is_refused() {
        let scratch = Scratch::new("link");
        fs::create_dir(scratch.0.join("elsewhere")).unwrap();
        symlink(scratch.0.join("elsewhere"), scratch.0.join("data/Trash")).unwrap();
        fs::write(scratch.0.join("own/file"), "text").unwrap();
        assert!(Trash::in_data(&scratch.0.join("data"), true).is_err());
        assert!(
            fs::read_dir(scratch.0.join("elsewhere"))
                .unwrap()
                .next()
                .is_none()
        );
    }
}
