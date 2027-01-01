//! Free space without deleting anything: Btrfs can store the files of games
//! and programs in less space. They keep their names, dates and contents, and
//! open as before.
use super::*;
use crate::Core::{
    platform::compression::{self, Method, PIECE, Packer, Spot, length},
    spacemap::{Listed, kinds::extension},
    threads,
};
use std::{
    ops::Range,
    os::unix::fs::FileExt,
    sync::{Mutex, PoisonError, atomic::AtomicU64},
};

/// The heading on the progress page.
pub(crate) const GROUP: &str = "Compress";
/// Btrfs gives out a drive in pieces of 4 KiB, so smaller files gain nothing.
const LEAST: u64 = 8 << 10;
/// How many pieces of its files show what a folder would come to.
const SAMPLES: usize = 96;
/// Looks at a single file before it is compressed as a whole.
const LOOKS: u64 = 8;
/// A folder with less to gain isn't worth a suggestion.
const WORTHWHILE: u64 = 100 << 20;

const FULL: Explanation = (
    "There isn’t enough free space to store this file again.",
    "Free up some space, then try again.",
);

const IN_USE: Explanation = (
    "The file is in use.",
    "Close the program that uses it, then try again.",
);

const METHODS: usize = Method::ALL.len();

/// A folder that a search looked into.
#[derive(Clone, Debug, Default)]
pub(crate) struct Place {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    /// The size of its files.
    pub(crate) bytes: u64,
    /// About how much space each method would free in the files that aren't
    /// compressed yet.
    pub(crate) gains: [u64; METHODS],
    /// About how much less the compressed ones take up already.
    pub(crate) saved: u64,
    /// What each method would free in those if they were stored as before.
    pub(crate) again: [u64; METHODS],
    /// This window may not change the files.
    pub(crate) locked: bool,
}

impl Place {
    pub(crate) fn gain(&self, method: Method) -> u64 {
        self.gains[method as usize]
    }

    /// Take over what became of the files. Without a method they were stored
    /// as before.
    pub(crate) fn update(&mut self, changed: &Changed, method: Option<Method>) {
        let (from, to) = if method.is_some() {
            (&mut self.gains, &mut self.again)
        } else {
            (&mut self.again, &mut self.gains)
        };
        let rest = |bytes: u64| ((bytes as f64 * changed.left) as u64).min(bytes);
        for (from, to) in from.iter_mut().zip(to) {
            let left = rest(*from);
            *to = to.saturating_add(*from - left);
            *from = left;
        }
        self.saved = if method.is_some() {
            self.saved.saturating_add(changed.bytes)
        } else {
            rest(self.saved)
        };
    }
}

/// What a search has done so far, for the window to show.
#[derive(Default)]
pub(crate) struct Watch {
    files: AtomicU64,
    done: AtomicU64,
    total: AtomicU64,
}

impl Watch {
    pub(crate) fn files(&self) -> u64 {
        self.files.load(Ordering::Relaxed)
    }

    /// How much of the testing is done, once the files are known.
    pub(crate) fn share(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed).min(total);
        (total > 0).then(|| (done as f64 / total as f64) as f32)
    }
}

/// Files that are compressed already, and ones that need to be stored as they
/// are, such as the disks of virtual machines.
fn unsuitable(extension: &str) -> bool {
    matches!(
        extension,
        "mp4"
            | "m4v"
            | "mkv"
            | "webm"
            | "avi"
            | "mov"
            | "wmv"
            | "flv"
            | "mpg"
            | "mpeg"
            | "m2ts"
            | "mts"
            | "3gp"
            | "ogv"
            | "bik"
            | "bk2"
            | "usm"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "heic"
            | "heif"
            | "avif"
            | "jxl"
            | "mp3"
            | "m4a"
            | "m4b"
            | "aac"
            | "ogg"
            | "opus"
            | "wma"
            | "flac"
            | "ape"
            | "ac3"
            | "zip"
            | "7z"
            | "rar"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "zst"
            | "lz4"
            | "lzma"
            | "cab"
            | "br"
            | "jar"
            | "apk"
            | "msix"
            | "appx"
            | "xpi"
            | "crx"
            | "vsix"
            | "nupkg"
            | "whl"
            | "docx"
            | "xlsx"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "wim"
            | "esd"
            | "swm"
            | "dmg"
            | "gho"
            | "tib"
            | "tibx"
            | "mrimg"
            | "vbk"
            | "vib"
            | "vhd"
            | "vhdx"
            | "avhd"
            | "avhdx"
            | "vmdk"
            | "vdi"
            | "qcow"
            | "qcow2"
            | "vmem"
            | "vmsn"
            | "hdd"
            | "mdf"
            | "ndf"
            | "ldf"
            | "edb"
    )
}

/// Files that programs keep changing. Btrfs stores every change in another
/// place, so a compressed one would soon be in many small pieces.
fn changing(extension: &str) -> bool {
    matches!(
        extension,
        "db" | "db3"
            | "sqlite"
            | "sqlite3"
            | "db-wal"
            | "db-shm"
            | "sqlite-wal"
            | "sqlite-shm"
            | "ldb"
            | "sst"
            | "journal"
            | "log"
            | "tmp"
            | "swp"
    )
}

/// The files in some folders that could be compressed.
struct Files {
    trees: Vec<Vec<Listed>>,
    drives: Vec<usize>,
    media: Vec<threads::Medium>,
}

fn suitable(folders: &[PathBuf], seen: &AtomicU64, cancel: &AtomicBool) -> Option<Files> {
    let wanted = listing::Wanted {
        folders,
        least: 1,
        shapes: false,
        movable: None,
        skip: &|_| false,
    };
    let listing::Listing {
        trees,
        drives,
        lanes,
        ..
    } = listing::list(&wanted, seen, cancel)?;
    Some(Files {
        trees,
        drives,
        media: lanes.media,
    })
}

/// Whether compressing a file can be worth it.
fn fits(file: &Listed) -> bool {
    if file.length < LEAST {
        return false;
    }
    let extension = extension(&file.path.to_string_lossy());
    !unsuitable(&extension) && !changing(&extension)
}

/// Read the piece of a file that this place is in.
fn piece(file: &fs::File, bytes: u64, at: u64) -> io::Result<Vec<u8>> {
    let start = at.min(bytes.saturating_sub(1)) / PIECE * PIECE;
    let mut data = vec![0; PIECE.min(bytes - start) as usize];
    file.read_exact_at(&mut data, start)?;
    Ok(data)
}

/// The part of this data that the method would leave out, from 0 to 1.
fn part(data: &[u8], method: Method) -> f64 {
    let bytes = compression::measure(data, method).min(data.len());
    1.0 - bytes as f64 / data.len().max(1) as f64
}

/// What one sample says about the file it is from.
#[derive(Clone, Copy, Default)]
struct Sample {
    gains: [f64; METHODS],
    saved: f64,
    again: [f64; METHODS],
}

impl std::ops::AddAssign for Sample {
    fn add_assign(&mut self, other: Self) {
        let gains = self.gains.iter_mut().zip(other.gains);
        for (sum, part) in gains.chain(self.again.iter_mut().zip(other.again)) {
            *sum += part;
        }
        self.saved += other.saved;
    }
}

/// Open a file if it still is the one on the list. Other programs can go on
/// using it.
fn open(file: &Listed) -> io::Result<(fs::File, Stamp)> {
    let (open, stamp) = fs_guard::read(&file.path, None)?;
    if stamp.same_as(file) {
        Ok((open, stamp))
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn sample(packer: &impl Packer, methods: &[Method], file: &Listed, at: u64) -> io::Result<Sample> {
    let (open, stamp) = open(file)?;
    let spot = packer.spot(&open, at)?;
    if spot == Spot::Special {
        return Ok(Sample::default());
    }
    let data = piece(&open, stamp.length, at)?;
    let mut parts = [0.0; METHODS];
    for &method in methods {
        parts[method as usize] = part(&data, method);
    }
    Ok(if let Spot::Packed(saved) = spot {
        Sample {
            saved,
            again: parts,
            ..Default::default()
        }
    } else {
        Sample {
            gains: parts,
            ..Default::default()
        }
    })
}

/// Evenly spaced places in all of the files together: which file, and where.
fn spread(files: &[&Listed], count: usize) -> Vec<(usize, u64)> {
    let ends: Vec<u64> = files
        .iter()
        .scan(0u64, |end, file| {
            *end = end.saturating_add(file.length);
            Some(*end)
        })
        .collect();
    let total = ends.last().copied().unwrap_or(0);
    let count = (count as u64).min(total.div_ceil(PIECE));
    (0..count)
        .map(|number| {
            let place =
                (u128::from(total) * u128::from(2 * number + 1) / u128::from(2 * count)) as u64;
            let file = ends
                .partition_point(|&end| end <= place)
                .min(files.len() - 1);
            let start = if file == 0 { 0 } else { ends[file - 1] };
            (file, place - start)
        })
        .collect()
}

/// See if this window may change the files, without changing one.
fn denied(files: &[&Listed], samples: &[(usize, u64)]) -> bool {
    let mut refused = false;
    for &(file, _) in samples.iter().take(LOOKS as usize) {
        match fs_guard::may_change(&files[file].path) {
            Ok(true) => return false,
            Ok(false) => refused = true,
            Err(_) => (),
        }
    }
    refused
}

/// The folder with the most to gain first, then those that are locked.
pub(crate) fn order(a: &Place, b: &Place, method: Method) -> std::cmp::Ordering {
    (a.locked, b.gain(method), b.saved)
        .cmp(&(b.locked, a.gain(method), a.saved))
        .then_with(|| a.name.cmp(&b.name))
}

/// Look into these folders, and see what each of the methods would free.
/// `None` if it was cancelled. A folder with little to gain is only kept if it
/// was chosen, which the last part of each entry says.
pub(crate) fn examine(
    folders: Vec<(String, PathBuf, bool)>,
    methods: &[Method],
    cancel: &AtomicBool,
    watch: &Watch,
) -> Option<Vec<Place>> {
    examine_with(&compression::Btrfs, &folders, methods, cancel, watch)
}

fn examine_with(
    packer: &impl Packer,
    chosen: &[(String, PathBuf, bool)],
    methods: &[Method],
    cancel: &AtomicBool,
    watch: &Watch,
) -> Option<Vec<Place>> {
    struct Folder<'a> {
        files: Vec<&'a Listed>,
        samples: Vec<(usize, u64)>,
        bytes: u64,
        lane: usize,
    }
    let paths: Vec<_> = chosen.iter().map(|(_, path, _)| path.clone()).collect();
    let files = suitable(&paths, &watch.files, cancel)?;
    let add = |sum: u64, file: &Listed| sum.saturating_add(file.length);
    let folders: Vec<_> = files
        .trees
        .iter()
        .zip(&files.drives)
        .zip(chosen)
        .map(|((tree, &lane), &(_, _, chosen))| {
            let bytes = tree.iter().fold(0, add);
            let files: Vec<_> = tree.iter().filter(|file| fits(file)).collect();
            // A folder that is smaller than what it should gain can't gain it.
            let enough = chosen || files.iter().copied().fold(0, add) >= WORTHWHILE;
            let samples = spread(&files, if enough { SAMPLES } else { 0 });
            Folder {
                files,
                samples,
                bytes,
                lane,
            }
        })
        .collect();
    let work: Vec<(usize, usize)> = folders
        .iter()
        .enumerate()
        .flat_map(|(folder, found)| (0..found.samples.len()).map(move |sample| (folder, sample)))
        .collect();
    watch.done.store(0, Ordering::Relaxed);
    watch.total.store(work.len() as u64, Ordering::Relaxed);
    let results = threads::map_lanes(
        files.media.clone(),
        work.len(),
        |index| folders[work[index].0].lane,
        |index| {
            if stopped(cancel) {
                return None;
            }
            let (folder, number) = work[index];
            let folder = &folders[folder];
            let (file, at) = folder.samples[number];
            let result = sample(packer, methods, folder.files[file], at).ok();
            watch.done.fetch_add(1, Ordering::Relaxed);
            result
        },
    );
    if stopped(cancel) {
        return None;
    }
    // A file that can't be read is counted as one that gains nothing.
    let mut sums = vec![Sample::default(); folders.len()];
    for (&(folder, _), result) in work.iter().zip(results) {
        sums[folder] += result.unwrap_or_default();
    }
    Some(
        chosen
            .iter()
            .zip(&folders)
            .zip(sums)
            .filter_map(|(((name, path, chosen), folder), sum)| {
                let tested = folder.files.iter().copied().fold(0, add);
                let share =
                    |part: f64| (tested as f64 * part / folder.samples.len().max(1) as f64) as u64;
                let gains = sum.gains.map(share);
                let saved = share(sum.saved);
                let most = gains.into_iter().fold(saved, u64::max);
                (*chosen || most >= WORTHWHILE).then(|| Place {
                    name: name.clone(),
                    path: path.clone(),
                    bytes: folder.bytes,
                    gains,
                    saved,
                    again: sum.again.map(share),
                    locked: denied(&folder.files, &folder.samples),
                })
            })
            .collect(),
    )
}

/// What became of the files in a folder.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Changed {
    pub(crate) path: PathBuf,
    /// The space that was freed, or taken up again.
    pub(crate) bytes: u64,
    /// The part of the files that is still to do, from 0 to 1.
    pub(crate) left: f64,
}

/// Whether enough of these parts gets smaller. Compressing a large file takes
/// a while, so a few pieces are tried first.
fn promising(
    file: &fs::File,
    bytes: u64,
    parts: &[Range<u64>],
    method: Method,
) -> io::Result<bool> {
    let all = length(parts);
    if all <= LOOKS * PIECE {
        return Ok(true);
    }
    let mut sum = 0.0;
    for look in 0..LOOKS {
        let mut left = all / LOOKS * look + all / (2 * LOOKS);
        let here = parts.iter().find(|part| {
            let inside = left < part.end - part.start;
            if !inside {
                left -= part.end - part.start;
            }
            inside
        });
        let at = here.map_or(0, |part| part.start) + left;
        sum += part(&piece(file, bytes, at)?, method);
    }
    Ok(sum / LOOKS as f64 >= 0.04)
}

/// The contents are the same as before, and so is the date of their last
/// change.
fn keep_date(file: &fs::File, stamp: &Stamp) {
    let now = file.metadata().and_then(|now| now.modified());
    if now.is_ok_and(|now| now != stamp.modified) {
        // It isn't worth failing for.
        let _ = file.set_times(fs::FileTimes::new().set_modified(stamp.modified));
    }
}

/// What was done to one file.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Done {
    /// The space that this freed, or took up again.
    bytes: u64,
    /// Nobody stopped it before the end.
    whole: bool,
}

/// Compress one file, or store it as before. `None` if the file is best left
/// as it is.
fn change(
    packer: &impl Packer,
    file: &Listed,
    method: Option<Method>,
    cancel: &AtomicBool,
) -> io::Result<Option<Done>> {
    let (held, stamp) = open(file)?;
    let before = packer.stored(&held)?;
    let (held, result) = if let Some(method) = method {
        let parts = &before.plain;
        if length(parts) < LEAST || !promising(&held, stamp.length, parts, method)? {
            return Ok(None);
        }
        // Linux sees to it that programs can go on using the file.
        let result = packer.pack(&held, parts, method, cancel);
        (held, result)
    } else {
        if before.packed.is_empty() {
            return Ok(None);
        }
        drop(held);
        // Nobody else can use the file until this is done.
        let (held, again) = fs_guard::rewrite(&file.path)?;
        if again != stamp {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let result = packer.unpack(&held, &before.packed, cancel);
        keep_date(&held, &stamp);
        (held, result)
    };
    let whole = match result {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => false,
        result => result.map(|()| true)?,
    };
    let after = packer.stored(&held)?.bytes;
    let bytes = if method.is_some() {
        before.bytes.saturating_sub(after)
    } else {
        after.saturating_sub(before.bytes)
    };
    Ok((bytes > 0 || !whole).then_some(Done { bytes, whole }))
}

/// Compress the files in these folders. Without a method, store them as they
/// were before.
pub(crate) fn repack(
    places: &[Place],
    method: Option<Method>,
    cancel: &AtomicBool,
    progress: &Progress,
) -> (Outcome, Vec<Changed>) {
    repack_with(&compression::Btrfs, places, method, cancel, progress)
}

/// Adds up what the threads did in one folder.
#[derive(Default)]
struct Sums {
    /// The space that was freed or taken up again, and in how many files.
    bytes: AtomicU64,
    files: AtomicU64,
    /// The size of the files that were changed, and of those still to do.
    done: AtomicU64,
    left: AtomicU64,
    skips: Mutex<Vec<(PathBuf, Explanation)>>,
}

fn repack_with(
    packer: &impl Packer,
    places: &[Place],
    method: Option<Method>,
    cancel: &AtomicBool,
    progress: &Progress,
) -> (Outcome, Vec<Changed>) {
    let change_made = if method.is_some() {
        Change::Compressed
    } else {
        Change::Unpacked
    };
    let mut out = Outcome {
        repacked: Some(Repacked::none(change_made)),
        ..Default::default()
    };
    let mut changes = Vec::new();
    let mut done = 0;
    progress.prepare_bytes(
        GROUP,
        places.len(),
        places
            .iter()
            .fold(0, |sum, place| sum.saturating_add(place.bytes)),
    );
    for place in places {
        progress.start(GROUP, &safe_display(&place.name));
        let sums = Sums::default();
        let files = suitable(
            std::slice::from_ref(&place.path),
            &AtomicU64::new(0),
            cancel,
        );
        if let Some(files) = &files {
            let mut files: Vec<_> = files.trees.iter().flatten().collect();
            // Small files first: what they free helps to store the large ones.
            files.sort_by_key(|file| file.length);
            let media = threads::Medium::of(&place.path);
            threads::map_lanes(
                vec![media],
                files.len(),
                |_| 0,
                |index| {
                    let file = files[index];
                    let wanted = method.is_none() || fits(file);
                    let add = |sum: &AtomicU64, bytes| sum.fetch_add(bytes, Ordering::Relaxed);
                    if stopped(cancel) {
                        if wanted {
                            add(&sums.left, file.length);
                        }
                        return;
                    }
                    if wanted {
                        match change(packer, file, method, cancel) {
                            Ok(Some(Done { bytes, whole })) => {
                                if bytes > 0 {
                                    add(&sums.bytes, bytes);
                                    add(&sums.files, 1);
                                }
                                let sum = if whole { &sums.done } else { &sums.left };
                                add(sum, file.length);
                            }
                            Ok(None) => (),
                            Err(e) => {
                                add(&sums.left, file.length);
                                let mut skips =
                                    sums.skips.lock().unwrap_or_else(PoisonError::into_inner);
                                skips.push((file.path.clone(), failure(&e)));
                            }
                        }
                    }
                    progress.advance(file.length);
                },
            );
        }
        let mut skips = sums
            .skips
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        skips.sort();
        for (path, explanation) in skips {
            out.skip(path.to_string_lossy().into_owned(), explanation);
        }
        let bytes = sums.bytes.into_inner();
        if let Some(sum) = &mut out.repacked {
            sum.files += sums.files.into_inner();
            sum.bytes = sum.bytes.saturating_add(bytes);
        }
        let left = if files.is_some() {
            let left = sums.left.into_inner() as f64;
            left / (left + sums.done.into_inner() as f64).max(1.0)
        } else {
            1.0
        };
        changes.push(Changed {
            path: place.path.clone(),
            bytes,
            left,
        });
        if stopped(cancel) {
            break;
        }
        done += place.bytes;
        progress.finish_location(done, bytes);
    }
    (out, changes)
}

/// Why a file couldn't be stored again.
fn failure(error: &io::Error) -> Explanation {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FULL,
        // Another program has it open, or is running it.
        io::ErrorKind::ResourceBusy | io::ErrorKind::ExecutableFileBusy => IN_USE,
        _ => file_failure(error),
    }
}

#[cfg(test)]
// A file can have only one part of a kind.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use compression::Stored;
    use std::collections::HashMap;

    /// Stands in for Btrfs. It stores every file as the estimate says, and
    /// nothing is done to the files themselves. They all have different sizes
    /// in a test, which tell them apart.
    #[derive(Default)]
    struct Pretend {
        packed: Mutex<HashMap<u64, Method>>,
        full: bool,
    }

    fn compressed(file: &fs::File, bytes: u64, method: Method) -> u64 {
        let pieces = (0..bytes.div_ceil(PIECE)).map(|number| {
            let data = piece(file, bytes, number * PIECE).unwrap();
            compression::measure(&data, method) as u64
        });
        pieces.sum()
    }

    impl Packer for Pretend {
        fn spot(&self, file: &fs::File, _: u64) -> io::Result<Spot> {
            let bytes = file.metadata()?.len();
            let method = self.packed.lock().unwrap().get(&bytes).copied();
            Ok(method.map_or(Spot::Plain, |method| {
                Spot::Packed(1.0 - compressed(file, bytes, method) as f64 / bytes as f64)
            }))
        }
        fn stored(&self, file: &fs::File) -> io::Result<Stored> {
            let bytes = file.metadata()?.len();
            let all = vec![0..bytes];
            let method = self.packed.lock().unwrap().get(&bytes).copied();
            Ok(match method {
                Some(method) => Stored {
                    packed: all,
                    bytes: compressed(file, bytes, method),
                    ..Default::default()
                },
                None => Stored {
                    plain: all,
                    bytes,
                    ..Default::default()
                },
            })
        }
        fn pack(
            &self,
            file: &fs::File,
            parts: &[Range<u64>],
            method: Method,
            _: &AtomicBool,
        ) -> io::Result<()> {
            if self.full {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let bytes = file.metadata()?.len();
            assert_eq!(length(parts), bytes);
            if compressed(file, bytes, method) < bytes {
                self.packed.lock().unwrap().insert(bytes, method);
            }
            Ok(())
        }
        fn unpack(&self, file: &fs::File, parts: &[Range<u64>], _: &AtomicBool) -> io::Result<()> {
            let bytes = file.metadata()?.len();
            assert_eq!(length(parts), bytes);
            assert!(self.packed.lock().unwrap().remove(&bytes).is_some());
            Ok(())
        }
    }

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Data like that of a program, which gets to about a third.
    fn soft(length: usize) -> Vec<u8> {
        let lines = (0u32..).flat_map(|number| {
            let word = number.wrapping_mul(0x9e37_79b9) >> 12;
            format!("{number:>9} entry {word:x} of the list\n").into_bytes()
        });
        lines.take(length).collect()
    }

    /// Data that doesn't get any smaller.
    fn dense(length: usize) -> Vec<u8> {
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

    type Maker = fn(usize) -> Vec<u8>;

    fn folder(name: &str, files: &[(&str, Maker, usize)]) -> Temp {
        let root = crate::Core::tests_folder();
        let root = root.join(format!("spaceclarity-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for &(path, make, bytes) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, make(bytes)).unwrap();
        }
        Temp(root)
    }

    fn look_with(packer: &impl Packer, root: &Path) -> Place {
        let found = examine_with(
            packer,
            &[("Game".into(), root.to_owned(), true)],
            &Method::ALL,
            &AtomicBool::new(false),
            &Watch::default(),
        );
        found.unwrap().remove(0)
    }

    fn listed(length: u64) -> Listed {
        let root = folder("compact-listed", &[("f", dense, 1)]);
        let files = suitable(
            std::slice::from_ref(&root.0),
            &AtomicU64::new(0),
            &AtomicBool::new(false),
        );
        let mut file = files.unwrap().trees.remove(0).remove(0);
        file.length = length;
        file
    }

    #[test]
    fn samples_are_spread_over_all_bytes() {
        let files = [listed(2 << 20), listed(6 << 20), listed(PIECE)];
        let files: Vec<_> = files.iter().collect();
        let samples = spread(&files, 64);
        assert_eq!(samples.len(), 64);
        assert!(samples.iter().all(|&(f, at)| at < files[f].length));
        let first = samples.iter().filter(|&&(file, _)| file == 0).count();
        assert_eq!(first, 16);
        // Never more samples than there are pieces.
        assert_eq!(spread(&files[2..], 64), [(0, PIECE / 2)]);
        assert!(spread(&[], 64).is_empty());
    }

    const MIB: u64 = 1 << 20;

    fn game(name: &str) -> Temp {
        const MIB: usize = 1 << 20;
        folder(
            name,
            &[
                ("data/level.pak", soft, 4 * MIB),
                ("data/dense.pak", dense, 2 * MIB),
                ("story.mkv", soft, 5 * MIB),
                ("save.db", soft, MIB),
                ("other.bin", dense, 40_000),
                ("small.txt", soft, 900),
            ],
        )
    }

    /// What a method frees in the one file that gets smaller.
    fn gain(root: &Path, method: Method) -> u64 {
        let file = fs::File::open(root.join("data/level.pak")).unwrap();
        4 * MIB - compressed(&file, 4 * MIB, method)
    }

    fn close(amount: u64, expected: u64) -> bool {
        amount.abs_diff(expected) < MIB / 4
    }

    #[test]
    fn every_method_compresses_a_folder_and_puts_it_back() {
        let root = game("compact");
        let (go, progress) = (AtomicBool::new(false), Progress::default());
        for method in Method::ALL {
            let drive = Pretend::default();
            let mut place = look_with(&drive, &root.0);
            assert_eq!(place.bytes, 12 * MIB + 40_900);
            // One look tells what each method would do. Nothing is gained in
            // files that don't get smaller.
            for method in Method::ALL {
                let (found, expected) = (place.gain(method), gain(&root.0, method));
                assert!(
                    expected > MIB && close(found, expected),
                    "{method:?} {found}"
                );
            }
            assert_eq!((place.saved, place.locked), (0, false));
            let before = place.clone();
            let freed = gain(&root.0, method);
            let places = [place.clone()];
            let (out, changes) = repack_with(&drive, &places, Some(method), &go, &progress);
            let done = out.repacked.unwrap();
            assert_eq!(
                (done.files, done.bytes, done.change),
                (1, freed, Change::Compressed)
            );
            assert_eq!(out.skipped, 0);
            let expected = Changed {
                path: root.0.clone(),
                bytes: freed,
                left: 0.0,
            };
            assert_eq!(changes, [expected]);
            let state = progress.snapshot();
            assert_eq!((state.finished, state.total), (place.bytes, place.bytes));
            // Compressed files are left alone on another attempt, also by
            // another method.
            let again = repack_with(&drive, &places, Some(method), &go, &progress).0;
            assert_eq!(again.repacked.unwrap().files, 0);
            // A new look finds what the window works out on its own.
            place.update(&changes[0], Some(method));
            assert_eq!(place.gains, [0; METHODS]);
            assert_eq!((place.saved, place.again), (freed, before.gains));
            let packed = look_with(&drive, &root.0);
            assert!(close(packed.saved, freed));
            let best = Method::Zstd as usize;
            assert!(close(packed.again[best], gain(&root.0, Method::Zstd)));
            assert!(close(packed.gains[best], 0));
            // Undo reaches every compressed file, whatever the method.
            let (out, changes) = repack_with(&drive, &places, None, &go, &progress);
            let undone = out.repacked.unwrap();
            assert_eq!(
                (undone.files, undone.bytes, undone.change),
                (1, freed, Change::Unpacked)
            );
            assert!(drive.packed.lock().unwrap().is_empty());
            place.update(&changes[0], None);
            assert_eq!((place.gains, place.saved), (before.gains, 0));
            assert_eq!(place.again, [0; METHODS]);
        }
        let level = fs::read(root.0.join("data/level.pak")).unwrap();
        assert_eq!(level, soft(4 * MIB as usize));
    }

    /// The same with the real thing, if temporary files are on Btrfs.
    #[test]
    fn btrfs_compresses_a_folder_and_puts_it_back() {
        let root = game("compact-real");
        let path = root.0.join("data/level.pak");
        if compression::methods(&path).is_empty() {
            return;
        }
        fs::File::open(&path).unwrap().sync_all().unwrap();
        let (go, progress) = (AtomicBool::new(false), Progress::default());
        let changed = || fs::metadata(&path).unwrap().modified().unwrap();
        let date = changed();
        for method in Method::ALL {
            let place = look_with(&compression::Btrfs, &root.0);
            let expected = gain(&root.0, method);
            assert!(close(place.gain(method), expected), "{place:?}");
            let places = [place];
            let (out, changes) = repack(&places, Some(method), &go, &progress);
            let done = out.repacked.unwrap();
            assert_eq!((done.files, out.skipped), (1, 0), "{:?}", out.skips);
            let share = done.bytes as f64 / expected as f64;
            assert!((0.9..1.1).contains(&share), "{done:?} {expected}");
            assert_eq!(changes[0].left, 0.0);
            let packed = look_with(&compression::Btrfs, &root.0);
            assert!(close(packed.saved, expected), "{packed:?}");
            let (out, _) = repack(&places, None, &go, &progress);
            let undone = out.repacked.unwrap();
            assert_eq!((undone.files, out.skipped), (1, 0), "{:?}", out.skips);
            assert_eq!(undone.bytes, done.bytes);
            assert_eq!(
                (changed(), look_with(&compression::Btrfs, &root.0).saved),
                (date, 0)
            );
        }
        // A program that has the file open doesn't keep it from being
        // compressed, but from being stored as before.
        let places = [look_with(&compression::Btrfs, &root.0)];
        let other = fs::File::open(&path).unwrap();
        let (out, _) = repack(&places, Some(Method::Zstd), &go, &progress);
        assert_eq!((out.repacked.unwrap().files, out.skipped), (1, 0));
        let (out, changes) = repack(&places, None, &go, &progress);
        assert_eq!((out.repacked.unwrap().files, out.skipped), (0, 1));
        assert_eq!((out.skips[0].reason, out.skips[0].advice), IN_USE);
        assert_eq!(changes[0].left, 1.0);
        drop(other);
        assert_eq!(fs::read(&path).unwrap(), soft(4 * MIB as usize));
    }

    #[test]
    fn a_drive_without_a_method_has_nothing_to_gain_from_it() {
        let root = game("compact-few");
        let place = examine_with(
            &Pretend::default(),
            &[("Game".into(), root.0.clone(), true)],
            &Method::ALL[1..],
            &AtomicBool::new(false),
            &Watch::default(),
        )
        .unwrap()
        .remove(0);
        assert_eq!(place.gain(Method::Lzo), 0);
        assert!(close(place.gain(Method::Zstd), gain(&root.0, Method::Zstd)));
    }

    #[test]
    fn a_full_drive_and_a_stop_leave_the_rest_to_do() {
        let root = folder(
            "compact-full",
            &[("a.bin", soft, 40_000), ("b.bin", soft, 50_000)],
        );
        let mut place = look_with(&Pretend::default(), &root.0);
        let full = Pretend {
            full: true,
            ..Default::default()
        };
        let go = AtomicBool::new(false);
        let method = Some(Method::Zstd);
        let places = [place.clone()];
        let (out, changes) = repack_with(&full, &places, method, &go, &Progress::default());
        assert_eq!(out.skipped, 2);
        assert_eq!((out.skips[0].reason, out.skips[0].advice), FULL);
        assert_eq!(out.skips[0].title, "a.bin");
        assert_eq!(changes[0].left, 1.0);
        let gains = place.gains;
        place.update(&changes[0], method);
        assert_eq!((place.gains, place.saved), (gains, 0));
        let stop = AtomicBool::new(true);
        let (out, changes) = repack_with(
            &Pretend::default(),
            &places,
            method,
            &stop,
            &Progress::default(),
        );
        assert_eq!((out.repacked.unwrap().files, out.skipped), (0, 0));
        assert_eq!((changes.len(), changes[0].left), (1, 1.0));
        assert!(
            examine_with(
                &Pretend::default(),
                &[("Game".into(), root.0.clone(), true)],
                &Method::ALL,
                &stop,
                &Watch::default()
            )
            .is_none()
        );
    }

    #[test]
    fn a_file_that_became_another_one_is_left_alone() {
        let root = folder("compact-changed", &[("a.bin", soft, 40_000)]);
        let files = suitable(
            std::slice::from_ref(&root.0),
            &AtomicU64::new(0),
            &AtomicBool::new(false),
        );
        let file = files.unwrap().trees.remove(0).remove(0);
        fs::write(&file.path, soft(40_001)).unwrap();
        for method in [Some(Method::Zstd), None] {
            let result = change(&Pretend::default(), &file, method, &AtomicBool::new(false));
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn a_folder_that_is_half_done_can_go_on() {
        let mut place = Place {
            gains: [100, 200, 300],
            ..Default::default()
        };
        let half = |bytes| Changed {
            path: PathBuf::new(),
            bytes,
            left: 0.5,
        };
        place.update(&half(140), Some(Method::Zstd));
        assert_eq!((place.gains, place.saved), ([50, 100, 150], 140));
        assert_eq!(place.again, place.gains);
        place.update(&half(70), None);
        assert_eq!((place.gains, place.saved), ([75, 150, 225], 70));
        assert_eq!(place.again, [25, 50, 75]);
    }

    #[test]
    fn little_to_gain_is_only_shown_for_a_chosen_folder() {
        let root = folder("compact-small", &[("a.bin", soft, 100_000)]);
        let run = |chosen| {
            examine_with(
                &Pretend::default(),
                &[("Small".into(), root.0.clone(), chosen)],
                &Method::ALL,
                &AtomicBool::new(false),
                &Watch::default(),
            )
            .unwrap()
            .len()
        };
        assert_eq!((run(false), run(true)), (0, 1));
    }

    #[test]
    fn a_large_file_is_only_tried_where_it_is_plain() {
        let root = folder("compact-tries", &[("a.bin", soft, 1)]);
        let path = root.0.join("a.bin");
        // Half of it gets smaller, and the other half doesn't.
        let half = 12 * PIECE;
        let data = [soft(half as usize), dense(half as usize)].concat();
        fs::write(&path, &data).unwrap();
        let file = fs::File::open(&path).unwrap();
        let tries = |parts: &[Range<u64>]| promising(&file, 2 * half, parts, Method::Zstd).unwrap();
        assert!(tries(&[0..half]));
        assert!(!tries(&[half..2 * half]));
        assert!(!tries(&[
            half..half + 6 * PIECE,
            half + 7 * PIECE..2 * half
        ]));
        assert!(tries(&[PIECE..6 * PIECE, half..half + 5 * PIECE]));
        // A few pieces are compressed without trying them.
        assert!(tries(&[half..half + PIECE]));
    }
}
