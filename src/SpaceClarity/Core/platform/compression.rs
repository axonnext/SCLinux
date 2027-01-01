//! Btrfs can compress parts of a file. The file keeps its name, dates and
//! contents, and Linux unpacks what a program reads. What a program writes
//! later is stored as it always was on that drive.
use super::estimate;
use std::{
    fs::File,
    io,
    ops::Range,
    os::{fd::AsRawFd, unix::fs::FileExt},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// The ways to compress a file, by how much they usually save.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Method {
    Lzo,
    Zlib,
    #[default]
    Zstd,
}

impl Method {
    pub(crate) const ALL: [Self; 3] = [Self::Lzo, Self::Zlib, Self::Zstd];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lzo => "LZO",
            Self::Zlib => "ZLIB",
            Self::Zstd => "ZSTD",
        }
    }

    /// The number that Btrfs has for it.
    fn number(self) -> u32 {
        match self {
            Self::Zlib => 1,
            Self::Lzo => 2,
            Self::Zstd => 3,
        }
    }
}

/// Every piece of a file of this size is compressed on its own.
pub(crate) const PIECE: u64 = estimate::PIECE as u64;
/// Btrfs gives out a drive in units of this size.
const UNIT: u64 = 4 << 10;

/// How a file is stored.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Stored {
    /// What could be compressed. Whatever is shared with a copy or a snapshot
    /// isn't in here, because both would then need space of their own.
    pub(crate) plain: Vec<Range<u64>>,
    /// What is compressed already.
    pub(crate) packed: Vec<Range<u64>>,
    /// About what the file takes up.
    pub(crate) bytes: u64,
}

/// How much there is in these parts of a file.
pub(crate) fn length(parts: &[Range<u64>]) -> u64 {
    parts.iter().map(|part| part.end - part.start).sum()
}

/// How a file is stored in one place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Spot {
    Plain,
    /// The part that was saved, from 0 to 1.
    Packed(f64),
    /// In another way that is best left alone.
    Special,
}

/// What the engine asks of Linux. Tests answer in its place.
pub(crate) trait Packer: Sync {
    /// How a file is stored around this place.
    fn spot(&self, file: &File, at: u64) -> io::Result<Spot>;
    /// How a whole file is stored.
    fn stored(&self, file: &File) -> io::Result<Stored>;
    /// Compress parts of a file that are plain.
    fn pack(
        &self,
        file: &File,
        parts: &[Range<u64>],
        method: Method,
        cancel: &AtomicBool,
    ) -> io::Result<()>;
    /// Store compressed parts of a file as they were. No other program may
    /// use it until this is done.
    fn unpack(&self, file: &File, parts: &[Range<u64>], cancel: &AtomicBool) -> io::Result<()>;
}

/// How much of the drive a piece of a file would take up.
pub(crate) fn measure(piece: &[u8], method: Method) -> usize {
    match method {
        Method::Lzo => estimate::lzo(piece),
        Method::Zlib => estimate::zlib(piece),
        Method::Zstd => estimate::zstd(piece),
    }
}

/// The methods that work in this folder.
pub(crate) fn methods(folder: &Path) -> &'static [Method] {
    if is_btrfs(folder).unwrap_or(false) {
        &Method::ALL
    } else {
        &[]
    }
}

/// Whether this is on Btrfs, and can be written to.
fn is_btrfs(folder: &Path) -> io::Result<bool> {
    let path = super::files::c(folder)?;
    let mut about = std::mem::MaybeUninit::<libc::statfs>::uninit();
    let mut mount = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends with a zero, and Linux fills in the structures.
    unsafe {
        checked(libc::statfs(path.as_ptr(), about.as_mut_ptr()))?;
        checked(libc::statvfs(path.as_ptr(), mount.as_mut_ptr()))?;
    }
    // SAFETY: both calls succeeded.
    let (about, mount) = unsafe { (about.assume_init(), mount.assume_init()) };
    Ok(about.f_type == libc::BTRFS_SUPER_MAGIC && mount.f_flag & libc::ST_RDONLY == 0)
}

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// The numbers of requests to Linux, as <linux/fs.h>, <linux/fiemap.h> and
/// <linux/btrfs.h> define them for every processor that SpaceClarity runs on.
mod ask {
    pub(super) const EXTENTS: libc::Ioctl = 0xc020_660b;
    pub(super) const FLAGS: libc::Ioctl = 0x8008_6601;
    pub(super) const SET_FLAGS: libc::Ioctl = 0x4008_6602;
    pub(super) const REWRITE: libc::Ioctl = 0x4030_9410;
}

/// What a file can be marked with.
mod mark {
    pub(super) const COMPRESS: i32 = 0x4;
    pub(super) const FIXED: i32 = 0x10;
    pub(super) const APPEND: i32 = 0x20;
    pub(super) const NEVER_COMPRESS: i32 = 0x400;
    pub(super) const VERIFIED: i32 = 0x10_0000;
    pub(super) const IN_PLACE: i32 = 0x80_0000;
    /// The ones that can be set on Btrfs.
    pub(super) const OWN: i32 =
        COMPRESS | NEVER_COMPRESS | 0x8 | FIXED | APPEND | 0x40 | 0x80 | 0x1_0000 | IN_PLACE;
}

/// Where a part of a file lies.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct Extent {
    start: u64,
    place: u64,
    length: u64,
    _reserved: [u64; 2],
    flags: u32,
    _more: [u32; 3],
}

impl Extent {
    const LAST: u32 = 0x1;
    /// Not on the drive yet, or nobody knows where.
    const UNKNOWN: u32 = 0x2 | 0x4;
    const ENCODED: u32 = 0x8;
    /// Kept together with the file's name.
    const INLINE: u32 = 0x200;
    /// Set aside, with nothing in it.
    const EMPTY: u32 = 0x800;
    const SHARED: u32 = 0x2000;

    fn is(&self, flags: u32) -> bool {
        self.flags & flags != 0
    }

    fn range(&self) -> Range<u64> {
        self.start..self.start.saturating_add(self.length)
    }

    /// Compressed, and only used here.
    fn packed(&self) -> bool {
        self.is(Self::ENCODED) && !self.is(Self::INLINE | Self::SHARED | Self::UNKNOWN)
    }

    fn plain(&self) -> bool {
        !self.is(Self::ENCODED | Self::INLINE | Self::SHARED | Self::UNKNOWN | Self::EMPTY)
    }
}

const AT_ONCE: usize = 128;

#[derive(Debug)]
#[repr(C)]
struct Request {
    start: u64,
    length: u64,
    flags: u32,
    found: u32,
    room: u32,
    _reserved: u32,
    extents: [Extent; AT_ONCE],
}

/// The parts of a file that lie in this range, in their order. Linux writes
/// out what is waiting first.
fn extents(file: &File, range: Range<u64>) -> io::Result<Vec<Extent>> {
    const WRITE_FIRST: u32 = 1;
    let mut all: Vec<Extent> = Vec::new();
    let mut start = range.start;
    while start < range.end {
        let mut request = Request {
            start,
            length: range.end - start,
            flags: WRITE_FIRST,
            found: 0,
            room: AT_ONCE as u32,
            _reserved: 0,
            extents: [Extent::default(); AT_ONCE],
        };
        // SAFETY: the structure is the one that Linux expects, and it says
        // how many entries it has.
        checked(unsafe { libc::ioctl(file.as_raw_fd(), ask::EXTENTS, &raw mut request) })?;
        let found = &request.extents[..(request.found as usize).min(AT_ONCE)];
        let Some(last) = found.last() else {
            break;
        };
        all.extend(found);
        let end = last.range().end;
        if last.is(Extent::LAST) || end <= start {
            break;
        }
        start = end;
    }
    Ok(all)
}

/// Make one range of those that touch each other.
fn joined(parts: impl Iterator<Item = Range<u64>>) -> Vec<Range<u64>> {
    let mut all: Vec<Range<u64>> = Vec::new();
    for part in parts {
        match all.last_mut() {
            Some(last) if last.end == part.start => last.end = part.end,
            _ => all.push(part),
        }
    }
    all
}

/// What compressed parts take up. Linux keeps that to itself, but it usually
/// puts the next part right behind. `None` if it did so nowhere.
fn taken(packed: &[Extent]) -> Option<f64> {
    let mut places: Vec<_> = packed
        .iter()
        .map(|part| (part.place, part.length))
        .collect();
    places.sort_unstable();
    places.dedup_by_key(|part| part.0);
    let (mut small, mut large, mut all) = (0u64, 0u64, 0u64);
    for two in places.windows(2) {
        let (distance, length) = (two[1].0 - two[0].0, two[0].1.next_multiple_of(UNIT));
        // Something else can lie between the two. A part that doesn't get
        // smaller isn't stored compressed.
        if distance < length && length <= PIECE {
            small += distance;
            large += length;
        }
    }
    for (_, length) in &places {
        all = all.saturating_add(*length);
    }
    (large > 0).then(|| all as f64 * (small as f64 / large as f64))
}

fn attributes(file: &File) -> io::Result<i32> {
    let mut flags: libc::c_int = 0;
    // SAFETY: Linux writes an `int` for this request.
    checked(unsafe { libc::ioctl(file.as_raw_fd(), ask::FLAGS, &raw mut flags) })?;
    Ok(flags)
}

fn set_attributes(file: &File, flags: i32) -> io::Result<()> {
    let flags: libc::c_int = flags & mark::OWN;
    // SAFETY: Linux reads an `int` for this request.
    checked(unsafe { libc::ioctl(file.as_raw_fd(), ask::SET_FLAGS, &raw const flags) }).map(drop)
}

/// The method that somebody has chosen for this file.
fn own_method(file: &File) -> Option<Vec<u8>> {
    let mut name = [0u8; 32];
    // SAFETY: the buffer is as large as Linux is told.
    let length = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"btrfs.compression".as_ptr(),
            name.as_mut_ptr().cast(),
            name.len(),
        )
    };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    Some(name[..length].to_vec())
}

fn set_own_method(file: &File, name: &[u8]) -> io::Result<()> {
    // SAFETY: the buffer is as large as Linux is told.
    checked(unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            c"btrfs.compression".as_ptr(),
            name.as_ptr().cast(),
            name.len(),
            0,
        )
    })
    .map(drop)
}

/// Whether another program is waiting for the file, which it had to itself.
fn wanted_elsewhere(file: &File) -> bool {
    // SAFETY: the file is open.
    let lease = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLEASE) };
    lease != libc::F_WRLCK
}

fn stop(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

/// What is rewritten before somebody can stop it again.
const STRETCH: u64 = 64 << 20;

/// Read parts of a file and write the same back.
fn rewrite(file: &File, parts: &[Range<u64>], cancel: &AtomicBool) -> io::Result<()> {
    let end = file.metadata()?.len();
    let mut data = vec![0; 1 << 20];
    for part in parts {
        let (mut at, end) = (part.start, part.end.min(end));
        while at < end {
            stop(cancel)?;
            if wanted_elsewhere(file) {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
            let piece = &mut data[..(end - at).min(1 << 20) as usize];
            file.read_exact_at(piece, at)?;
            file.write_all_at(piece, at)?;
            at += piece.len() as u64;
        }
    }
    // How it is stored is only decided now.
    file.sync_data()
}

pub(crate) struct Btrfs;

impl Packer for Btrfs {
    fn spot(&self, file: &File, at: u64) -> io::Result<Spot> {
        if !compressible(file)? {
            return Ok(Spot::Special);
        }
        // Enough of the neighbours to see where this part ends on the drive.
        let around = at.saturating_sub(4 * PIECE)..at.saturating_add(4 * PIECE);
        let extents = extents(file, around)?;
        let Some(here) = extents.iter().find(|part| part.range().contains(&at)) else {
            return Ok(Spot::Special);
        };
        if here.plain() {
            return Ok(Spot::Plain);
        }
        if !here.packed() {
            return Ok(Spot::Special);
        }
        let packed: Vec<_> = extents.into_iter().filter(Extent::packed).collect();
        let whole: u64 = packed.iter().map(|part| part.length).sum();
        let part = match taken(&packed) {
            Some(bytes) => bytes / whole.max(1) as f64,
            None => guess(file, &packed[..1])? / packed[0].length.max(1) as f64,
        };
        Ok(Spot::Packed((1.0 - part).clamp(0.0, 1.0)))
    }

    fn stored(&self, file: &File) -> io::Result<Stored> {
        let extents = extents(file, 0..u64::MAX)?;
        let packed: Vec<_> = extents.iter().copied().filter(Extent::packed).collect();
        let compressed = if packed.is_empty() {
            0.0
        } else {
            match taken(&packed) {
                Some(bytes) => bytes,
                None => guess(file, &packed)?,
            }
        };
        let others = extents.iter().filter(|part| !part.packed());
        let bytes = others.fold(compressed as u64, |sum, part| {
            sum.saturating_add(part.length)
        });
        if !compressible(file)? {
            return Ok(Stored {
                bytes,
                ..Default::default()
            });
        }
        Ok(Stored {
            plain: joined(
                extents
                    .iter()
                    .filter(|part| part.plain())
                    .map(Extent::range),
            ),
            packed: joined(packed.iter().map(Extent::range)),
            bytes,
        })
    }

    fn pack(
        &self,
        file: &File,
        parts: &[Range<u64>],
        method: Method,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        #[repr(C)]
        struct Rewrite {
            start: u64,
            length: u64,
            flags: u64,
            threshold: u32,
            method: u32,
            _unused: [u32; 4],
        }
        const COMPRESS: u64 = 1;
        const WRITE_NOW: u64 = 2;
        for part in parts {
            let mut start = part.start;
            while start < part.end {
                stop(cancel)?;
                let length = (part.end - start).min(STRETCH);
                let request = Rewrite {
                    start,
                    length,
                    flags: COMPRESS | WRITE_NOW,
                    threshold: 0,
                    method: method.number(),
                    _unused: [0; 4],
                };
                // SAFETY: the structure is the one that Linux expects.
                checked(unsafe {
                    libc::ioctl(file.as_raw_fd(), ask::REWRITE, &raw const request)
                })?;
                start += length;
            }
        }
        Ok(())
    }

    fn unpack(&self, file: &File, parts: &[Range<u64>], cancel: &AtomicBool) -> io::Result<()> {
        // The drive may be set to compress everything that is written.
        let (before, method) = (attributes(file)?, own_method(file));
        set_attributes(file, before & !mark::COMPRESS | mark::NEVER_COMPRESS)?;
        let result = rewrite(file, parts, cancel);
        let _ = file.sync_data();
        set_attributes(file, before)?;
        if let Some(name) = method {
            set_own_method(file, &name)?;
        }
        result
    }
}

/// Whether Btrfs can compress this file at all.
fn compressible(file: &File) -> io::Result<bool> {
    let fixed = mark::FIXED | mark::APPEND | mark::VERIFIED | mark::IN_PLACE;
    Ok(attributes(file)? & fixed == 0)
}

/// What the first of these parts take up if they were compressed like most
/// are, and the others like them.
fn guess(file: &File, packed: &[Extent]) -> io::Result<f64> {
    let end = file.metadata()?.len();
    let (mut small, mut large) = (0, 0);
    for part in packed.iter().take(4) {
        let length = part.length.min(PIECE).min(end.saturating_sub(part.start));
        let mut data = vec![0; length as usize];
        file.read_exact_at(&mut data, part.start)?;
        small += measure(&data, Method::Zstd) as u64;
        large += length.next_multiple_of(UNIT);
    }
    let all: u64 = packed.iter().map(|part| part.length).sum();
    Ok(all as f64 * small as f64 / large.max(1) as f64)
}

#[cfg(test)]
// A file can have only one part of a kind.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::{
        super::files::{Peace, keep_to_oneself},
        *,
    };
    use std::{fs, path::PathBuf};

    /// A folder on Btrfs, or `None` if the one for temporary files is on
    /// another file system.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Option<Self> {
            let path =
                crate::Core::tests_folder().join(format!("sc-btrfs-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            let scratch = Self(path);
            (!methods(&scratch.0).is_empty()).then_some(scratch)
        }

        fn file(&self, name: &str, data: &[u8]) -> File {
            fs::write(self.0.join(name), data).unwrap();
            let mut how = File::options();
            let file = how.read(true).write(true).open(self.0.join(name));
            let file = file.unwrap();
            file.sync_all().unwrap();
            file
        }

        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.0.join(name)).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    static GO: AtomicBool = AtomicBool::new(false);

    fn text(length: usize) -> Vec<u8> {
        let lines = (0u64..).flat_map(|number| {
            let word = number.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40;
            format!("{number:>9} entry {word:x} of the log\n").into_bytes()
        });
        lines.take(length).collect()
    }

    fn noise(length: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        };
        std::iter::repeat_with(next)
            .flatten()
            .take(length)
            .collect()
    }

    fn extent(start: u64, place: u64, length: u64, flags: u32) -> Extent {
        Extent {
            start,
            place,
            length,
            flags,
            ..Default::default()
        }
    }

    #[test]
    fn the_next_part_shows_where_one_ends() {
        let part =
            |number: u64, place: u64| extent(number * PIECE, place << 10, PIECE, Extent::ENCODED);
        assert_eq!(taken(&[]), None);
        assert_eq!(taken(&[part(0, 400)]), None);
        // 32, 40 and 24 KiB, and the last one is taken to be like them.
        let close = [part(0, 400), part(1, 432), part(2, 472), part(3, 496)];
        assert_eq!(taken(&close), Some(4.0 * 32.0 * 1024.0));
        // The order on the drive can be another one.
        let mixed = [part(0, 472), part(1, 400), part(2, 496), part(3, 432)];
        assert_eq!(taken(&mixed), taken(&close));
        // What lies between two parts may belong to another file.
        let apart = [part(0, 400), part(1, 900), part(2, 2000), part(3, 2032)];
        assert_eq!(taken(&apart), Some(4.0 * 32.0 * 1024.0));
        assert_eq!(taken(&apart[..3]), None);
        // The same part can be used twice.
        let twice = [part(0, 400), part(1, 400), part(2, 432)];
        assert_eq!(taken(&twice), Some(2.0 * 32.0 * 1024.0));
    }

    #[test]
    fn ranges_that_touch_become_one() {
        let parts = [0..4, 4..9, 12..14, 14..15, 20..21];
        let all = joined(parts.into_iter());
        assert_eq!(all, [0..9, 12..15, 20..21]);
        assert_eq!(length(&all), 13);
        assert_eq!(joined(std::iter::empty()), []);
    }

    #[test]
    fn a_file_is_compressed_and_stored_as_before() {
        let Some(scratch) = Scratch::new("there-and-back") else {
            return;
        };
        let data = text(3_000_000);
        for method in Method::ALL {
            let file = scratch.file("log", &data);
            let before = Btrfs.stored(&file).unwrap();
            let size = (data.len() as u64).next_multiple_of(UNIT);
            assert_eq!((&before.plain[..], before.bytes), (&[0..size][..], size));
            assert!(before.packed.is_empty());
            assert_eq!(Btrfs.spot(&file, 700_000).unwrap(), Spot::Plain);

            Btrfs.pack(&file, &before.plain, method, &GO).unwrap();
            let after = Btrfs.stored(&file).unwrap();
            assert!(after.plain.is_empty(), "{method:?} {after:?}");
            assert_eq!(after.packed, before.plain);
            let pieces = data.chunks(PIECE as usize);
            let expected: usize = pieces.map(|piece| measure(piece, method)).sum();
            let share = after.bytes as f64 / expected as f64;
            assert!(
                (0.8..1.25).contains(&share),
                "{method:?} {after:?} {expected}"
            );
            let Spot::Packed(saved) = Btrfs.spot(&file, 700_000).unwrap() else {
                panic!("{method:?}");
            };
            let all = 1.0 - after.bytes as f64 / size as f64;
            assert!((saved - all).abs() < 0.1, "{method:?} {saved} {all}");
            assert_eq!(scratch.read("log"), data);

            assert_eq!(keep_to_oneself(&file, Peace::Unused).unwrap(), Some(true));
            let marks = attributes(&file).unwrap();
            Btrfs.unpack(&file, &after.packed, &GO).unwrap();
            assert_eq!(attributes(&file).unwrap(), marks);
            let again = Btrfs.stored(&file).unwrap();
            assert!(again.packed.is_empty(), "{method:?} {again:?}");
            assert_eq!(again.bytes, size);
            drop(file);
            assert_eq!(scratch.read("log"), data);
        }
    }

    #[test]
    fn only_the_wanted_part_is_changed() {
        let Some(scratch) = Scratch::new("part") else {
            return;
        };
        let data = text(2 << 20);
        let file = scratch.file("half", &data);
        let (half, end) = (1 << 20, 2 << 20);
        Btrfs.pack(&file, &[0..half], Method::Zstd, &GO).unwrap();
        let now = Btrfs.stored(&file).unwrap();
        assert_eq!((now.packed, now.plain), (vec![0..half], vec![half..end]));
        assert!(now.bytes > half && now.bytes < half + half / 2);
        assert!(matches!(Btrfs.spot(&file, 9).unwrap(), Spot::Packed(_)));
        assert_eq!(Btrfs.spot(&file, half + 9).unwrap(), Spot::Plain);
        // Something that doesn't get smaller stays as it is.
        let other = scratch.file("noise", &noise(1 << 20));
        Btrfs.pack(&other, &[0..half], Method::Zstd, &GO).unwrap();
        assert!(Btrfs.stored(&other).unwrap().packed.is_empty());
        let stop = AtomicBool::new(true);
        for result in [
            Btrfs.pack(&file, &[half..end], Method::Zstd, &stop),
            Btrfs.unpack(&file, &[0..half], &stop),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        }
        assert_eq!(scratch.read("half"), data);
    }

    #[test]
    fn small_and_empty_files_are_harmless() {
        let Some(scratch) = Scratch::new("small") else {
            return;
        };
        for length in [0, 1, 900, 5000, 9000, 140_000] {
            let data = text(length);
            let file = scratch.file("small", &data);
            let now = Btrfs.stored(&file).unwrap();
            Btrfs.pack(&file, &now.plain, Method::Zlib, &GO).unwrap();
            let packed = Btrfs.stored(&file).unwrap();
            assert!(packed.bytes <= now.bytes.max(UNIT), "{length} {packed:?}");
            Btrfs.spot(&file, 0).unwrap();
            assert_eq!(Btrfs.spot(&file, 1 << 30).unwrap(), Spot::Special);
            assert_eq!(scratch.read("small"), data);
        }
    }

    #[test]
    fn what_has_a_copy_is_left_alone() {
        let Some(scratch) = Scratch::new("copy") else {
            return;
        };
        let data = text(600_000);
        let file = scratch.file("one", &data);
        let two = File::create_new(scratch.0.join("two")).unwrap();
        const CLONE: libc::Ioctl = 0x4004_9409;
        // SAFETY: both files are open.
        checked(unsafe { libc::ioctl(two.as_raw_fd(), CLONE, file.as_raw_fd()) }).unwrap();
        two.sync_all().unwrap();
        let now = Btrfs.stored(&file).unwrap();
        assert!(now.plain.is_empty() && now.packed.is_empty(), "{now:?}");
        assert!(now.bytes >= data.len() as u64);
        assert_eq!(Btrfs.spot(&file, 5).unwrap(), Spot::Special);
        drop(two);
        fs::remove_file(scratch.0.join("two")).unwrap();
        // A file like the disk of a virtual machine.
        let fixed = File::create_new(scratch.0.join("fixed")).unwrap();
        set_attributes(&fixed, mark::IN_PLACE).unwrap();
        fixed.write_all_at(&data, 0).unwrap();
        let now = Btrfs.stored(&fixed).unwrap();
        assert!(now.plain.is_empty() && now.packed.is_empty());
        assert_eq!(Btrfs.spot(&fixed, 5).unwrap(), Spot::Special);
    }

    #[test]
    fn a_program_that_wants_the_file_stops_the_work() {
        let Some(scratch) = Scratch::new("wanted") else {
            return;
        };
        let data = text(3 << 20);
        let file = scratch.file("file", &data);
        Btrfs.pack(&file, &[0..3 << 20], Method::Zstd, &GO).unwrap();
        let parts = Btrfs.stored(&file).unwrap().packed;
        assert_eq!(keep_to_oneself(&file, Peace::Unused).unwrap(), Some(true));
        let path = scratch.0.join("file");
        let reader = std::thread::spawn(move || fs::read(path).unwrap());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(9);
        while !wanted_elsewhere(&file) {
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        let result = Btrfs.unpack(&file, &parts, &GO).unwrap_err();
        assert_eq!(result.raw_os_error(), Some(libc::EBUSY));
        drop(file);
        assert_eq!(reader.join().unwrap(), data);
    }

    #[test]
    fn other_file_systems_have_no_methods() {
        assert!(methods(Path::new("/proc")).is_empty());
        assert!(methods(Path::new("/nowhere/at/all")).is_empty());
        assert!(methods(Path::new("with\0zero")).is_empty());
    }
}
