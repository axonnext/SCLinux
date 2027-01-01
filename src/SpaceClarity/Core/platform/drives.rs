//! The drives of this computer, by the folders where Linux has mounted them.
//! Linux mounts many things that are no drive, such as the files of the
//! kernel, and one drive can be mounted in several places.
use super::files;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::{CStr, OsString},
    fs, io, mem,
    os::{
        fd::{AsRawFd, BorrowedFd},
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{FileTypeExt, MetadataExt},
        },
    },
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
};

/// One line of `/proc/self/mountinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mount {
    /// Its number, which `statx` gives for everything that is in it.
    pub id: u64,
    /// The number of the file system. Two places with the same one show parts
    /// of the same drive.
    pub device: u64,
    /// The part of the file system that is shown here.
    pub root: PathBuf,
    pub place: PathBuf,
    /// The type of the file system, such as `ext4`.
    pub kind: String,
    /// The device or server that it comes from.
    pub source: PathBuf,
    pub read_only: bool,
}

/// Spaces and a few other characters are written as `\040` there.
fn plain(text: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((&byte, next)) = rest.split_first() {
        let digit = |at: usize| next.get(at).filter(|d| matches!(d, b'0'..=b'7'));
        rest = next;
        if byte == b'\\'
            && let (Some(a), Some(b), Some(c)) = (digit(0), digit(1), digit(2))
        {
            out.push(((a & 7) << 6) | ((b & 7) << 3) | (c & 7));
            rest = &next[3..];
        } else {
            out.push(byte);
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

fn parse(text: &[u8]) -> Vec<Mount> {
    let line = |line: &[u8]| {
        let fields: Vec<_> = line.split(|&byte| byte == b' ').collect();
        // Any number of fields comes before this sign.
        let sign = 6 + fields.get(6..)?.iter().position(|field| *field == b"-")?;
        let text = |at: usize| std::str::from_utf8(fields.get(at)?).ok();
        let (major, minor) = text(2)?.split_once(':')?;
        Some(Mount {
            id: text(0)?.parse().ok()?,
            device: libc::makedev(major.parse().ok()?, minor.parse().ok()?),
            root: plain(fields[3]),
            place: plain(fields[4]),
            kind: text(sign + 1)?.to_owned(),
            source: plain(fields.get(sign + 2)?),
            read_only: fields[5].split(|&byte| byte == b',').any(|o| o == b"ro"),
        })
    };
    text.split(|&byte| byte == b'\n').filter_map(line).collect()
}

pub(crate) fn mounts() -> Vec<Mount> {
    fs::read("/proc/self/mountinfo")
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// Where the files of a type of file system are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nature {
    /// On a drive of this computer.
    Drive,
    /// On another computer.
    Network,
    /// In memory, in the kernel, or in a file on one of the drives.
    Other,
}

fn nature(kind: &str) -> Nature {
    const DRIVES: [&str; 22] = [
        "apfs", "bcachefs", "btrfs", "exfat", "ext2", "ext3", "ext4", "f2fs", "fuseblk", "hfs",
        "hfsplus", "jfs", "msdos", "nilfs2", "ntfs", "ntfs3", "reiserfs", "udf", "ufs", "vfat",
        "xfs", "zfs",
    ];
    const NETWORKS: [&str; 17] = [
        "9p",
        "afs",
        "ceph",
        "cifs",
        "davfs",
        "fuse.davfs2",
        "fuse.glusterfs",
        "fuse.rclone",
        "fuse.s3fs",
        "fuse.sshfs",
        "glusterfs",
        "ncpfs",
        "nfs",
        "nfs4",
        "smb3",
        "smbfs",
        "sshfs",
    ];
    if DRIVES.contains(&kind) {
        Nature::Drive
    } else if NETWORKS.contains(&kind) {
        Nature::Network
    } else {
        Nature::Other
    }
}

/// Whether this is a drive of this computer, and nothing that only looks like
/// one.
pub(crate) fn is_drive(mount: &Mount) -> bool {
    nature(&mount.kind) == Nature::Drive
}

/// A drive and every place where it is mounted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Drive {
    /// The place that stands for it.
    pub place: PathBuf,
    pub device: u64,
    pub kind: String,
    pub source: PathBuf,
    pub network: bool,
    pub read_only: bool,
}

/// What the computer starts from. People never see these as drives.
fn hidden(place: &Path) -> bool {
    const PARTS: [&str; 6] = ["/boot", "/dev", "/efi", "/proc", "/sys", "/snap"];
    let run = place.starts_with("/run") && !place.starts_with("/run/media");
    let inner = ["/var/lib/docker", "/var/lib/containers", "/var/lib/snapd"];
    run || PARTS
        .iter()
        .chain(&inner)
        .any(|part| place.starts_with(part))
}

/// Where the system's own files are on a computer that shows them through
/// something else at `/`, such as Fedora Silverblue.
const BEHIND: [&str; 3] = ["/sysroot", "/var", "/home"];

fn find_drives(mounts: &[Mount]) -> Vec<Drive> {
    let mut drives: Vec<Drive> = Vec::new();
    // What was mounted last hides what was there before.
    let seen = |mount: &&Mount| {
        let last = mounts.iter().rev().find(|other| other.place == mount.place);
        last.is_some_and(|last| last.id == mount.id)
    };
    for mount in mounts.iter().filter(seen) {
        let nature = nature(&mount.kind);
        let top = mount.place == Path::new("/");
        if nature == Nature::Other && !top || hidden(&mount.place) {
            continue;
        }
        // A file that is shown in another place isn't a drive.
        if !top
            && mount
                .place
                .symlink_metadata()
                .is_ok_and(|meta| !meta.is_dir())
        {
            continue;
        }
        let same = drives.iter_mut().find(|drive| drive.device == mount.device);
        let Some(drive) = same else {
            drives.push(Drive {
                place: mount.place.clone(),
                device: mount.device,
                kind: mount.kind.clone(),
                source: mount.source.clone(),
                network: nature == Nature::Network,
                read_only: mount.read_only,
            });
            continue;
        };
        let length = |path: &Path| path.components().count();
        if length(&mount.place) < length(&drive.place) {
            drive.place.clone_from(&mount.place);
        }
        drive.read_only &= mount.read_only;
    }
    let top = drives
        .iter()
        .position(|drive| drive.place == Path::new("/"));
    if let Some(top) = top
        && nature(&drives[top].kind) == Nature::Other
    {
        // Something stands in front of the drive that has the files.
        let behind = BEHIND.iter().find_map(|place| {
            let mount = mounts
                .iter()
                .rfind(|mount| mount.place == Path::new(place))?;
            drives.iter().position(|drive| drive.device == mount.device)
        });
        if let Some(behind) = behind.filter(|&behind| behind != top) {
            drives[behind].place = "/".into();
            drives.remove(top);
        }
    }
    drives.sort_by(|a, b| {
        let key = |drive: &Drive| (drive.place != Path::new("/"), drive.network);
        key(a).cmp(&key(b)).then_with(|| a.place.cmp(&b.place))
    });
    drives
}

pub(crate) fn all() -> Vec<Drive> {
    find_drives(&mounts())
}

pub fn system_drive() -> PathBuf {
    "/".into()
}

/// The places of every drive, that of the system first.
pub fn drives() -> Vec<PathBuf> {
    all().into_iter().map(|drive| drive.place).collect()
}

/// Whether the drive at this place is one of this computer.
pub fn local_capacity_drive(root: &Path) -> bool {
    let drives = all();
    drives
        .iter()
        .any(|drive| drive.place == root && !drive.network)
}

/// The mount that a path is in. Of two at the same place, the later one is in
/// front.
pub(crate) fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    let length = |mount: &&Mount| mount.place.as_os_str().len();
    let around = mounts.iter().filter(|mount| path.starts_with(&mount.place));
    around.max_by_key(length)
}

/// The drive that a path is on.
pub(crate) fn drive_of(path: &Path) -> Option<Drive> {
    let mounts = mounts();
    let mount = mount_of(&mounts, path)?;
    let drives = find_drives(&mounts);
    let same = drives.iter().find(|drive| drive.device == mount.device);
    // Without a drive of its own, it is in memory or in front of `/`.
    same.cloned()
}

/// Whether a path is on a drive of this computer, and not in memory or on
/// another computer. A path that isn't there yet belongs to the folder that
/// it would be in.
pub(crate) fn on_local_drive(path: &Path) -> bool {
    let mounts = mounts();
    mount_of(&mounts, path).is_some_and(|mount| {
        nature(&mount.kind) == Nature::Drive
            // The files of a container or a live system.
            || matches!(mount.kind.as_str(), "overlay" | "composefs" | "fuse.ecryptfs" | "ecryptfs")
    })
}

fn statvfs(path: &Path) -> io::Result<libc::statvfs> {
    let path = files::c(path)?;
    // SAFETY: every field of this struct may be zero, and the path ends with
    // a zero.
    unsafe {
        let mut found: libc::statvfs = mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut found) == 0 {
            Ok(found)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// Where the space of a drive can be asked for. At `/`, there can be
/// something in front of it.
fn inside(place: &Path) -> PathBuf {
    if place != Path::new("/") {
        return place.to_owned();
    }
    let mounts = mounts();
    let front = mount_of(&mounts, place).is_some_and(|m| nature(&m.kind) == Nature::Other);
    let behind = BEHIND.iter().map(Path::new).find(|behind| {
        let mount = mounts.iter().rfind(|mount| mount.place == **behind);
        mount.is_some_and(|mount| nature(&mount.kind) == Nature::Drive)
    });
    behind.filter(|_| front).unwrap_or(place).to_owned()
}

/// What people can still use, and the size of the drive.
pub fn disk_space(path: &Path) -> io::Result<(u64, u64)> {
    let space = statvfs(&inside(path))?;
    let unit = space.f_frsize as u64;
    let bytes = |blocks: u64| blocks.saturating_mul(unit);
    Ok((bytes(space.f_bavail), bytes(space.f_blocks)))
}

/// What is in use. Some file systems keep a part for the administrator, which
/// is neither in use nor free.
pub(crate) fn used_space(path: &Path) -> io::Result<u64> {
    let space = statvfs(&inside(path))?;
    let blocks = space.f_blocks.saturating_sub(space.f_bfree);
    Ok(blocks.saturating_mul(space.f_frsize as u64))
}

/// A drive by the folder where it is mounted. There are only a few of them,
/// so their names are kept for as long as the program runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Place(&'static str);

impl Place {
    pub(crate) fn new(path: &str) -> Self {
        static KNOWN: LazyLock<Mutex<BTreeSet<&'static str>>> = LazyLock::new(Mutex::default);
        let path = if path.len() > 1 {
            path.trim_end_matches('/')
        } else {
            path
        };
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(name) = known.get(path) {
            return Self(name);
        }
        let name = Box::leak(path.to_owned().into_boxed_str());
        known.insert(name);
        Self(name)
    }

    /// The drive that a path is on.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        Some(Self::new(drive_of(path)?.place.to_str()?))
    }

    pub(crate) fn name(self) -> &'static str {
        self.0
    }

    pub(crate) fn path(self) -> &'static Path {
        Path::new(self.0)
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Whether files on a drive can have more names, and links that lead to them.
pub(crate) fn has_links(path: &Path) -> bool {
    const WITHOUT: [&str; 3] = ["exfat", "msdos", "vfat"];
    drive_of(path).is_none_or(|drive| !WITHOUT.contains(&drive.kind.as_str()))
}

/// What people call the drive at a place, if they gave it a name.
pub(crate) fn name(place: &Path) -> Option<String> {
    let drives = all();
    drives
        .iter()
        .find(|drive| drive.place == place)
        .and_then(label)
}

/// The name that somebody gave to a drive.
pub(crate) fn label(drive: &Drive) -> Option<String> {
    listed(drive, "/dev/disk/by-label")
}

/// The number that a file system got when it was made.
pub(crate) fn uuid(drive: &Drive) -> Option<String> {
    listed(drive, "/dev/disk/by-uuid")
}

/// The name of a drive in a folder that has a link for each of them.
fn listed(drive: &Drive, links: &str) -> Option<String> {
    let device = fs::canonicalize(&drive.source).ok()?;
    let entries = fs::read_dir(links).ok()?;
    let mut entries = entries.flatten();
    let entry =
        entries.find(|entry| fs::canonicalize(entry.path()).is_ok_and(|to| to == device))?;
    unescaped(entry.file_name().as_bytes())
}

/// Spaces and a few other characters are written as `\x20` there.
fn unescaped(name: &[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(name.len());
    let mut rest = name;
    while let Some((&byte, next)) = rest.split_first() {
        rest = next;
        if byte == b'\\'
            && let [b'x', a, b, ..] = next
            && let Some(code) = std::str::from_utf8(&[*a, *b])
                .ok()
                .and_then(|code| u8::from_str_radix(code, 16).ok())
        {
            out.push(code);
            rest = &next[3..];
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out)
        .ok()
        .filter(|name| !name.trim().is_empty())
}

/// The folder in which the kernel describes the device behind a file system.
pub(crate) fn device_folder(source: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(source).ok()?;
    if !meta.file_type().is_block_device() {
        return None;
    }
    let (major, minor) = (libc::major(meta.rdev()), libc::minor(meta.rdev()));
    fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()
}

/// The whole drives that a device is on. A partition is on one, and one that
/// is encrypted or made of several drives can be on many.
pub(crate) fn whole_drives(folder: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut open = vec![folder.to_owned()];
    while let Some(folder) = open.pop() {
        let below: Vec<_> = fs::read_dir(folder.join("slaves"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| fs::canonicalize(entry.path()).ok())
            .collect();
        if !below.is_empty() && found.len() < 64 {
            open.extend(below);
            continue;
        }
        let whole = if folder.join("partition").exists() {
            folder.parent().map(Path::to_owned)
        } else {
            Some(folder)
        };
        found.extend(whole);
    }
    found
}

/// Whether a drive has to move its head to read something. `None` if Linux
/// doesn't know.
pub fn seek_penalty(path: &Path) -> Option<bool> {
    let drive = drive_of(path)?;
    if drive.network {
        return None;
    }
    let devices = whole_drives(&device_folder(&drive.source)?);
    let turning = |device: &PathBuf| {
        let text = fs::read_to_string(device.join("queue/rotational")).ok()?;
        Some(text.trim() == "1")
    };
    // One slow drive among several makes all of them slow.
    devices
        .iter()
        .map(turning)
        .reduce(|a, b| Some(a? || b?))
        .flatten()
}

/// What Btrfs says about one of its parts. Only the beginning is used.
#[repr(C)]
struct PartInfo {
    number: u64,
    name: [u8; 256],
    parent: u64,
    folder: u64,
    generation: u64,
    flags: u64,
    own: [u8; 16],
    /// The part that this one was copied from. Zero for any other part.
    copied_from: [u8; 16],
    received: [u8; 16],
    changes: [u64; 4],
    times: [[u64; 2]; 4],
    reserved: [u64; 8],
}

/// Whether a folder is a snapshot that Btrfs made of other files.
pub(crate) fn snapshot(place: BorrowedFd<'_>, name: &CStr) -> bool {
    /// `_IOR(0x94, 60, struct btrfs_ioctl_get_subvol_info_args)`
    const ASK: libc::Ioctl = {
        let size = size_of::<PartInfo>() as libc::Ioctl;
        (2 << 30) | (size << 16) | (0x94 << 8) | 60
    };
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NONBLOCK;
    let Ok(folder) = files::open_in(place, name, flags) else {
        return false;
    };
    // SAFETY: every field of this struct may be zero, it has the size that is
    // part of the request, and it outlives the call.
    unsafe {
        let mut info: PartInfo = mem::zeroed();
        libc::ioctl(folder.as_raw_fd(), ASK, &raw mut info) == 0 && info.copied_from != [0; 16]
    }
}

/// What belongs to one drive although it is mounted in a place of its own.
/// Parts that can be seen in their usual place as well only count there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Extent {
    /// Further mounts of the drive, by their numbers.
    pub mounts: BTreeMap<u64, PathBuf>,
    /// Folders that are shown in one of those places already.
    pub elsewhere: HashSet<(u64, u64)>,
    /// The mount at the top isn't the drive, but stands in front of it. Its
    /// own files are on the drive in another place.
    pub front: Option<u64>,
}

/// Find the parts of the drive that is mounted in this place.
pub(crate) fn extent(place: &Path) -> Extent {
    let mounts = mounts();
    let number = |path: &Path| files::look_at(path).ok().map(|look| look.id());
    extent_of(&mounts, place, number)
}

fn extent_of(
    mounts: &[Mount],
    place: &Path,
    number: impl Fn(&Path) -> Option<(u64, u64)>,
) -> Extent {
    let mut extent = Extent::default();
    let drives = find_drives(mounts);
    let drive = drives.iter().find(|drive| drive.place == place);
    let (Some(drive), Some(top)) = (drive, mount_of(mounts, place)) else {
        return extent;
    };
    let mut shown: Vec<&Mount> = Vec::new();
    if top.device == drive.device {
        shown.push(top);
    } else {
        extent.front = Some(top.id);
    }
    let in_front = |mount: &&Mount| {
        let last = mounts.iter().rfind(|other| other.place == mount.place);
        last.is_some_and(|last| last.id == mount.id)
    };
    let same = mounts.iter().filter(in_front).filter(|mount| {
        mount.device == drive.device && mount.id != top.id && !hidden(&mount.place)
    });
    let mut others: Vec<_> = same.collect();
    others.sort_by_key(|mount| mount.place.components().count());
    for mount in others {
        // The whole of it is in a folder that is shown already.
        let inside = |other: &&&Mount| mount.root.starts_with(&other.root);
        match shown.iter().find(inside) {
            None => shown.push(mount),
            // Behind another system, people know these folders by this place.
            Some(other) if extent.front.is_some() && other.place == Path::new("/sysroot") => {
                extent.elsewhere.extend(number(&mount.place));
                shown.push(mount);
            }
            Some(_) => continue,
        }
        extent.mounts.insert(mount.id, mount.place.clone());
    }
    extent
}

#[cfg(test)]
mod tests {
    use super::*;

    const UBUNTU: &str = "\
22 27 0:20 / /sys rw,nosuid shared:7 - sysfs sysfs rw
23 27 0:21 / /proc rw,nosuid shared:13 - proc proc rw
24 27 0:5 / /dev rw,nosuid shared:2 - devtmpfs udev rw,size=8044380k
26 27 0:23 / /run rw,nosuid shared:5 - tmpfs tmpfs rw,size=1617020k
27 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw,errors=remount-ro
47 27 7:0 / /snap/core22/1663 ro,nodev shared:31 - squashfs /dev/loop0 ro
52 27 259:1 / /boot/efi rw,relatime shared:41 - vfat /dev/nvme0n1p1 rw,fmask=0077
60 27 8:1 / /mnt/Old\\040Photos rw,relatime shared:70 - ext4 /dev/sda1 rw
61 27 8:17 / /media/ann/STICK rw,nosuid shared:71 - vfat /dev/sdb1 rw
62 27 0:50 / /mnt/nas rw,relatime shared:72 - nfs4 server:/share rw
63 26 0:51 / /run/user/1000/doc rw,nosuid shared:73 - fuse.portal portal rw
64 27 259:2 /var/lib/app /srv/app rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
";

    #[test]
    fn drives_are_what_people_take_for_one() {
        let drives = find_drives(&parse(UBUNTU.as_bytes()));
        let places: Vec<_> = drives
            .iter()
            .map(|d| (d.place.to_str().unwrap(), d.network))
            .collect();
        assert_eq!(
            places,
            [
                ("/", false),
                ("/media/ann/STICK", false),
                ("/mnt/Old Photos", false),
                ("/mnt/nas", true)
            ]
        );
        assert_eq!(drives[0].source, Path::new("/dev/nvme0n1p2"));
    }

    #[test]
    fn the_parts_of_a_btrfs_drive_are_one_drive() {
        let fedora = "\
60 1 0:33 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,subvolid=257
70 60 0:33 /home /home rw,relatime shared:30 - btrfs /dev/nvme0n1p3 rw,subvolid=256
71 60 259:2 / /boot rw,relatime shared:31 - ext4 /dev/nvme0n1p2 rw
";
        let drives = find_drives(&parse(fedora.as_bytes()));
        assert_eq!(drives.len(), 1);
        assert_eq!(
            (&*drives[0].place, &*drives[0].kind),
            (Path::new("/"), "btrfs")
        );
    }

    #[test]
    fn the_drive_behind_a_read_only_system_stands_for_it() {
        let silverblue = "\
60 1 0:40 / / ro,relatime shared:1 - overlay composefs ro
61 60 0:33 /root /sysroot ro,relatime shared:2 - btrfs /dev/vda3 rw
62 60 0:33 /root/ostree/deploy/x/var /var rw,relatime shared:3 - btrfs /dev/vda3 rw
63 62 0:33 /home /var/home rw,relatime shared:4 - btrfs /dev/vda3 rw
";
        let drives = find_drives(&parse(silverblue.as_bytes()));
        assert_eq!(drives.len(), 1);
        assert_eq!(
            (&*drives[0].place, &*drives[0].kind),
            (Path::new("/"), "btrfs")
        );
        assert!(!drives[0].read_only);
    }

    #[test]
    fn parts_of_a_drive_are_found_once() {
        let extent = |text: &str, place: &str| {
            extent_of(&parse(text.as_bytes()), Path::new(place), |path| {
                Some((7, path.as_os_str().len() as u64))
            })
        };
        // A folder that is shown in a second place has its files in the first.
        assert_eq!(extent(UBUNTU, "/"), Extent::default());
        let fedora = "\
60 1 0:33 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw
70 60 0:33 /home /home rw,relatime shared:30 - btrfs /dev/nvme0n1p3 rw
71 60 259:2 / /boot rw,relatime shared:31 - ext4 /dev/nvme0n1p2 rw
72 60 0:33 /home/ann/site /srv/site rw,relatime shared:32 - btrfs /dev/nvme0n1p3 rw
73 60 8:1 / /mnt/data rw,relatime shared:33 - ext4 /dev/sda1 rw
";
        let parts = extent(fedora, "/");
        assert_eq!(parts.mounts, BTreeMap::from([(70, "/home".into())]));
        assert!(parts.elsewhere.is_empty() && parts.front.is_none());
        assert_eq!(extent(fedora, "/mnt/data"), Extent::default());
        assert_eq!(extent(fedora, "/usr"), Extent::default());
        // On Fedora Atomic, /var is a folder deep inside of /sysroot.
        let atomic = "\
60 1 0:40 / / ro,relatime shared:1 - overlay composefs ro
61 60 0:33 /root /sysroot ro,relatime shared:2 - btrfs /dev/vda3 rw
62 60 0:33 /root/ostree/deploy/x/var /var rw,relatime shared:3 - btrfs /dev/vda3 rw
63 62 0:33 /home /var/home rw,relatime shared:4 - btrfs /dev/vda3 rw
";
        let parts = extent(atomic, "/");
        let places: Vec<_> = parts.mounts.values().map(|p| p.to_str().unwrap()).collect();
        assert_eq!(places, ["/sysroot", "/var", "/var/home"]);
        assert_eq!(parts.elsewhere, HashSet::from([(7, 4)]));
        assert_eq!(parts.front, Some(60));
    }

    #[test]
    fn the_question_about_parts_has_the_size_that_btrfs_expects() {
        assert_eq!(size_of::<PartInfo>(), 504);
    }

    #[test]
    fn a_path_is_in_the_nearest_mount() {
        let mounts = parse(UBUNTU.as_bytes());
        let place = |path: &str| mount_of(&mounts, Path::new(path)).unwrap().id;
        assert_eq!(place("/home/ann/file"), 27);
        assert_eq!(place("/mnt/Old Photos/a.jpg"), 60);
        assert_eq!(place("/mnt/Old Photos 2"), 27);
        assert_eq!(place("/"), 27);
    }

    #[test]
    fn this_computer_has_a_system_drive() {
        let drives = drives();
        assert_eq!(drives.first().map(PathBuf::as_path), Some(Path::new("/")));
        let (free, total) = disk_space(Path::new("/")).unwrap();
        assert!(free <= total && total > 0);
        assert!(used_space(Path::new("/")).unwrap() <= total);
        assert!(on_local_drive(Path::new("/usr/bin")));
        assert!(!on_local_drive(Path::new("/proc/self")));
        assert_eq!(Place::of(Path::new("/usr")), Some(Place::new("/")));
        assert_eq!(Place::new("/mnt/data/"), Place::new("/mnt/data"));
    }

    #[test]
    fn names_of_drives_can_have_spaces() {
        assert_eq!(unescaped(br"My\x20Disk").as_deref(), Some("My Disk"));
        assert_eq!(unescaped(b"DATA").as_deref(), Some("DATA"));
        assert_eq!(unescaped(br"\x20"), None);
    }
}
