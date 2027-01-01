//! Find files with the same contents, and folders with the same files. Chosen
//! copies move to the Trash, or files become another name for one that
//! stays. The search only reads. Before a copy goes, it is compared byte for
//! byte with one that stays, while neither of them can be changed.
use super::*;
use crate::Core::{
    platform::files::{self, Peace},
    spacemap::Listed,
    threads::{self, Lanes, Medium},
};
use fs_guard::Held;

mod folders;
use folders::within;
use std::{
    io::{Read, Seek, SeekFrom},
    sync::atomic::AtomicU64,
};
use whole::{Retired, retire_file};

/// Read at a time. A multiple of 16, which `Digest` depends on.
const CHUNK: usize = 1 << 20;
/// Files of the same size are told apart by this much of their beginning and
/// end first. Few of them have to be read in full.
const EDGE: usize = 32 << 10;
/// Of a file larger than this, samples can be enough for the search.
pub(crate) const SAMPLED: u64 = 64 << 20;
/// How many samples there are. Each is one chunk.
const SAMPLES: u64 = 4;
/// The heading for these files on the progress and results pages.
pub(crate) const GROUP: &str = "Duplicate files";

const GONE: Explanation = (
    "The copy that stays has changed or can’t be read.",
    "Search again to compare the files.",
);

const DIFFERENT: Explanation = (
    "The files don’t have the same contents.",
    "Both were left as they are.",
);

const NO_LINKS: Explanation = (
    "This drive can’t have hard links.",
    "Move the copy to the Trash instead.",
);

const OTHER_RIGHTS: Explanation = (
    "The files have different owners or permissions.",
    "Both were left as they are.",
);

const TOO_MANY_NAMES: Explanation = (
    "The copy that stays can’t have more hard links.",
    "Move the copy to the Trash instead.",
);

/// Where to look, and the smallest file to compare.
#[derive(Clone, Debug)]
pub(crate) struct Search {
    pub(crate) folders: Vec<PathBuf>,
    pub(crate) least: u64,
    /// Read only samples of the largest files.
    pub(crate) samples: bool,
    /// Folders that Settings leaves out.
    pub(crate) without: catalog::LeftOut,
}

/// What a search has done so far, for the window to show.
#[derive(Default)]
pub(crate) struct Watch {
    files: AtomicU64,
    done: AtomicU64,
    total: AtomicU64,
}

impl Watch {
    /// Files looked at in the chosen folders.
    pub(crate) fn files(&self) -> u64 {
        self.files.load(Ordering::Relaxed)
    }

    /// How much of the reading is done, once it is known how much there is.
    pub(crate) fn share(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed).min(total);
        (total > 0).then(|| (done as f64 / total as f64) as f32)
    }
}

/// One of several files with the same contents.
#[derive(Clone, Debug)]
pub(crate) struct Twin {
    path: PathBuf,
    /// When it was put here, as far as the drive can tell.
    since: SystemTime,
    /// Read-only files are never moved or deleted.
    fixed: bool,
    /// It has other names, so nothing is freed if this one goes.
    linked: bool,
    /// `None` in the demo, which has no files.
    stamp: Option<Stamp>,
}

impl Twin {
    fn new(path: PathBuf, stamp: Stamp, linked: bool) -> Self {
        Self {
            path,
            since: stamp.modified,
            fixed: stamp.readonly,
            linked,
            stamp: Some(stamp),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn since(&self) -> SystemTime {
        self.since
    }

    pub(crate) fn fixed(&self) -> bool {
        self.fixed
    }

    /// The same file, with more names than before.
    fn linked(&self, stamp: Option<Stamp>) -> Self {
        Self {
            linked: true,
            stamp,
            ..self.clone()
        }
    }

    /// Whether this one can't be chosen.
    pub(crate) fn stays(&self) -> bool {
        self.fixed || self.linked
    }

    /// Only copies on the same drive can become one file. Btrfs counts each of
    /// its parts as one.
    pub(crate) fn drive(&self) -> u64 {
        match &self.stamp {
            Some(stamp) => stamp.drive(),
            None => crate::Core::demo::drive_number(&self.path),
        }
    }
}

/// Files or folders with the same contents, the oldest first.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub(crate) bytes: u64,
    /// How many files each of these folders has in it. Zero for files.
    pub(crate) inside: u64,
    /// Only samples of these files were compared.
    pub(crate) probable: bool,
    pub(crate) twins: Vec<Twin>,
    /// Copies that aren't listed, because they are in the copy of a folder.
    pub(crate) covered: Vec<Twin>,
}

impl Group {
    fn new(bytes: u64, probable: bool, mut twins: Vec<Twin>) -> Self {
        twins.sort_by(|a, b| {
            let length = |twin: &Twin| twin.path.as_os_str().len();
            (a.since, length(a), &a.path).cmp(&(b.since, length(b), &b.path))
        });
        Self {
            bytes,
            inside: 0,
            probable,
            twins,
            covered: Vec::new(),
        }
    }

    /// The number of files that one copy is.
    pub(crate) fn files(&self) -> u64 {
        self.inside.max(1)
    }

    /// The copy that stays if every other one goes: the first that can't be
    /// chosen, or the oldest.
    fn keeper(&self) -> usize {
        self.twins.iter().position(Twin::stays).unwrap_or(0)
    }

    /// What all copies but one take up.
    pub(crate) fn extra(&self) -> u64 {
        self.bytes
            .saturating_mul((self.twins.len() as u64).saturating_sub(1))
    }

    /// Every copy that can go while one stays, or while one stays on each
    /// drive. One that can't be chosen stays in any case. Without one, the
    /// oldest does.
    pub(crate) fn extras(&self, each_drive: bool) -> Vec<usize> {
        let drive = |twin: &Twin| if each_drive { twin.drive() } else { 0 };
        let staying = self.twins.iter().filter(|twin| twin.stays());
        let mut kept: HashSet<_> = staying.map(drive).collect();
        let mut extras = Vec::new();
        for (index, twin) in self.twins.iter().enumerate() {
            if !kept.insert(drive(twin)) && !twin.stays() {
                extras.push(index);
            }
        }
        extras
    }
}

/// A fictional copy for the demo: its path, its age in days, and whether it
/// is read-only.
pub(crate) type Copied<'a> = (&'a str, u64, bool);

/// The result of a search. The groups that waste the most come first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Found {
    pub(crate) groups: Vec<Group>,
    /// Folders that are equal as a whole, each before the ones inside it.
    /// Their files are in `groups` too.
    pub(crate) folders: Vec<Group>,
    /// Files looked at.
    pub(crate) files: u64,
    /// Files and folders that couldn't be compared.
    pub(crate) missed: u64,
}

impl Found {
    fn new(groups: Vec<Group>, mut folders: Vec<Group>, files: u64, missed: u64) -> Self {
        folders.retain(|group| group.twins.len() > 1);
        Self {
            groups: sorted(groups),
            folders,
            files,
            missed,
        }
    }

    /// The list for copies that go: equal folders as a whole, and what isn't
    /// in a copy of one of them. Only files can become links.
    pub(crate) fn listed(&self, links: bool) -> Vec<Group> {
        if links || self.folders.is_empty() {
            return self.groups.clone();
        }
        let mut copies: HashSet<PathBuf> = HashSet::new();
        let mut listed = Vec::new();
        for group in self.folders.iter().chain(&self.groups) {
            let twins = group.twins.iter().cloned();
            let (covered, twins) = twins.partition(|twin| within(&twin.path, &copies));
            let group = Group {
                twins,
                covered,
                ..*group
            };
            if group.twins.len() < 2 {
                continue;
            }
            if group.inside > 0 {
                if group.twins.iter().all(Twin::stays) {
                    continue;
                }
                let keeper = group.keeper();
                let others = group.twins.iter().enumerate();
                let others = others.filter(|&(index, _)| index != keeper);
                copies.extend(others.map(|(_, twin)| twin.path.clone()));
            }
            listed.push(group);
        }
        sorted(listed)
    }

    /// What is left of the list after these files have gone.
    pub(crate) fn without(&self, gone: &HashSet<PathBuf>) -> Self {
        self.left(gone, &HashMap::new())
    }

    /// What is left of it after copies have been replaced.
    pub(crate) fn after(&self, merged: &Merged) -> Self {
        self.left(&merged.gone, &merged.linked)
    }

    fn left(&self, gone: &HashSet<PathBuf>, linked: &HashMap<PathBuf, Option<Stamp>>) -> Self {
        let file = |twin: &Twin| {
            let stays = !within(&twin.path, gone);
            stays.then(|| match linked.get(&twin.path) {
                Some(stamp) => twin.linked(stamp.clone()),
                None => twin.clone(),
            })
        };
        let left = |groups: &[Group], left: &dyn Fn(&Twin) -> Option<Twin>| {
            let group = |group: &Group| Group {
                twins: group.twins.iter().filter_map(left).collect(),
                covered: Vec::new(),
                ..*group
            };
            groups.iter().map(group).collect()
        };
        // A folder that has lost one of its files isn't equal to the others.
        let changed: HashSet<&Path> = if self.folders.is_empty() {
            HashSet::new()
        } else {
            let files = gone.iter().chain(linked.keys());
            files.flat_map(|path| path.ancestors()).collect()
        };
        let folder = |twin: &Twin| {
            let stays = !changed.contains(twin.path.as_path()) && !within(&twin.path, gone);
            stays.then(|| twin.clone())
        };
        Self::new(
            left(&self.groups, &file),
            left(&self.folders, &folder),
            self.files,
            self.missed,
        )
    }

    /// Fictional files. Nothing about them can lead to a real one.
    pub(crate) fn demo(groups: Vec<(u64, u64, Vec<Copied>)>, files: u64, samples: bool) -> Self {
        let now = SystemTime::now();
        let groups: Vec<Group> = groups
            .into_iter()
            .map(|(inside, bytes, twins)| {
                let twins = twins
                    .into_iter()
                    .map(|(path, days, fixed)| Twin {
                        path: path.into(),
                        since: now - Duration::from_secs(days * 86_400),
                        fixed,
                        linked: false,
                        stamp: None,
                    })
                    .collect();
                Group {
                    inside,
                    ..Group::new(bytes, samples && bytes > SAMPLED * inside.max(1), twins)
                }
            })
            .collect();
        let (folders, groups) = groups.into_iter().partition(|group| group.inside > 0);
        Self::new(groups, folders, files, 0)
    }
}

/// Leave out what is alone. The groups that waste the most come first.
fn sorted(mut groups: Vec<Group>) -> Vec<Group> {
    groups.retain(|group| group.twins.len() > 1);
    groups.sort_by(|a, b| {
        b.extra()
            .cmp(&a.extra())
            .then_with(|| a.twins[0].path.cmp(&b.twins[0].path))
    });
    groups
}

/// Copies to move to the Trash or to replace, and the ones that stay.
#[derive(Clone, Debug)]
pub(crate) struct Choice {
    /// Only the target displayed for this choice may be used for symbolic links.
    pub(crate) symbolic: bool,
    pub(crate) bytes: u64,
    /// How many files each of these folders has in it. Zero for files.
    pub(crate) inside: u64,
    pub(crate) going: Vec<Twin>,
    pub(crate) staying: Vec<Twin>,
}

impl Choice {
    /// The number of files that one copy is.
    pub(crate) fn files(&self) -> u64 {
        self.inside.max(1)
    }
}

/// Places that belong to the system, to programs or to games. Two of their
/// files can be equal and still both be needed, so nothing in them is compared.
pub(crate) struct Private {
    folders: Vec<PathBuf>,
    /// Where drives begin.
    tops: Vec<PathBuf>,
}

/// Folders with these names, wherever they are. Names with a dot in front
/// belong to programs too.
const PROGRAMS: [&str; 7] = [
    "AppData",
    "WindowsApps",
    "steamapps",
    "SteamLibrary",
    "XboxGames",
    "Epic Games",
    "GOG Games",
];

impl Private {
    pub(crate) fn new() -> Self {
        let mut folders = catalog::program_places();
        let program = std::env::current_exe().and_then(|exe| exe.canonicalize());
        folders.extend(program.ok().and_then(|exe| Some(exe.parent()?.to_owned())));
        folders.extend(crate::Core::storage::app_dir().ok());
        Self {
            folders,
            tops: platform::drives(),
        }
    }

    /// Whether this folder is one of them. The folders above it aren't checked.
    fn named(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
            return false;
        };
        // Another system can be on a drive, such as Windows.
        let top = path
            .parent()
            .is_some_and(|above| self.tops.iter().any(|top| top == above));
        name.starts_with('.')
            || PROGRAMS.contains(&&*name)
            || (top && catalog::guarded::of_a_system(&name))
            || self.folders.iter().any(|folder| folder == path)
    }

    /// Whether this folder is inside one of them, or is one.
    pub(crate) fn covers(&self, path: &Path) -> bool {
        path.ancestors().any(|folder| self.named(folder))
    }
}

/// MurmurHash3 for 64-bit computers, by Austin Appleby, who gave it to the
/// public domain. It tells files apart and protects nothing: `keeper` looks
/// at every byte again before a copy goes.
#[derive(Default)]
pub(super) struct Digest(u64, u64, u64);

impl Digest {
    const C1: u64 = 0x87c3_7b91_1142_53d5;
    const C2: u64 = 0x4cf5_ad43_2745_937f;

    fn first(&mut self, k: u64) {
        self.0 ^= k
            .wrapping_mul(Self::C1)
            .rotate_left(31)
            .wrapping_mul(Self::C2);
    }

    fn second(&mut self, k: u64) {
        self.1 ^= k
            .wrapping_mul(Self::C2)
            .rotate_left(33)
            .wrapping_mul(Self::C1);
    }

    /// Only the last part may have a length that isn't a multiple of 16.
    pub(super) fn add(&mut self, data: &[u8]) {
        let word = |bytes: &[u8]| {
            let mut word = [0; 8];
            word[..bytes.len()].copy_from_slice(bytes);
            u64::from_le_bytes(word)
        };
        self.2 += data.len() as u64;
        let (blocks, rest) = data.as_chunks::<16>();
        for block in blocks {
            self.first(word(&block[..8]));
            self.0 = self
                .0
                .rotate_left(27)
                .wrapping_add(self.1)
                .wrapping_mul(5)
                .wrapping_add(0x52dc_e729);
            self.second(word(&block[8..]));
            self.1 = self
                .1
                .rotate_left(31)
                .wrapping_add(self.0)
                .wrapping_mul(5)
                .wrapping_add(0x3849_5ab5);
        }
        if rest.len() > 8 {
            self.second(word(&rest[8..]));
        }
        if !rest.is_empty() {
            self.first(word(&rest[..rest.len().min(8)]));
        }
    }

    pub(super) fn finish(self) -> u128 {
        fn mix(mut k: u64) -> u64 {
            k = (k ^ (k >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
            k = (k ^ (k >> 33)).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
            k ^ (k >> 33)
        }
        let Self(mut a, mut b, length) = self;
        a ^= length;
        b ^= length;
        a = a.wrapping_add(b);
        b = b.wrapping_add(a);
        (a, b) = (mix(a), mix(b));
        a = a.wrapping_add(b);
        b = b.wrapping_add(a);
        u128::from(a) << 64 | u128::from(b)
    }
}

/// Fill the buffer, unless the file ends first.
fn fill(file: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut full = 0;
    while full < buffer.len() {
        match file.read(&mut buffer[full..]) {
            Ok(0) => break,
            Ok(count) => full += count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e),
        }
    }
    Ok(full)
}

fn buffer(bytes: u64) -> Vec<u8> {
    vec![0; usize::try_from(bytes).map_or(CHUNK, |bytes| bytes.clamp(1, CHUNK))]
}

/// A file that has the same size as another one.
struct Candidate {
    file: Listed,
    lane: usize,
    /// Set once the file has been opened and its edges have been read.
    read: Option<Look>,
}

/// What reading a file has told.
struct Look {
    stamp: Stamp,
    digest: u128,
}

impl Candidate {
    fn path(&self) -> &Path {
        &self.file.path
    }

    fn length(&self) -> u64 {
        self.file.length
    }

    /// Open the file that was listed. Other programs may go on using it.
    fn open(&self) -> io::Result<(fs::File, Stamp)> {
        let (file, stamp) = fs_guard::read(self.path(), None)?;
        if stamp.same_as(&self.file) {
            Ok((file, stamp))
        } else {
            Err(changed())
        }
    }

    /// How long it takes to look at the edges. Opening a file takes about as
    /// long as reading 64 KiB.
    fn effort(&self) -> u64 {
        2 * EDGE as u64 + self.length().min(2 * EDGE as u64)
    }

    /// Whether the edges are the whole file.
    fn small(&self) -> bool {
        self.length() <= 2 * EDGE as u64
    }

    /// Whether samples are read instead of the whole file.
    fn sampled(&self, samples: bool) -> bool {
        samples && self.length() > SAMPLED
    }

    fn edges(&self) -> io::Result<Look> {
        let (mut file, stamp) = self.open()?;
        let mut digest = Digest::default();
        let size = if self.small() {
            self.length() as usize
        } else {
            EDGE
        };
        let mut data = vec![0; size];
        if fill(&mut file, &mut data)? != data.len() {
            return Err(changed());
        }
        digest.add(&data);
        if !self.small() {
            file.seek(SeekFrom::Start(self.length() - EDGE as u64))?;
            if fill(&mut file, &mut data)? != data.len() {
                return Err(changed());
            }
            digest.add(&data);
        }
        unchanged(&file, stamp, digest)
    }

    /// Read places that are spread over the file, from its beginning to its end.
    fn samples(&self, cancel: &AtomicBool, watch: &Watch) -> io::Result<Look> {
        let (mut file, stamp) = self.open()?;
        let mut digest = Digest::default();
        let mut data = vec![0; CHUNK];
        let last = self
            .length()
            .checked_sub(CHUNK as u64)
            .ok_or_else(changed)?;
        for sample in 0..SAMPLES {
            if stopped(cancel) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let at = if sample + 1 < SAMPLES {
                last / (SAMPLES - 1) * sample
            } else {
                last
            };
            file.seek(SeekFrom::Start(at))?;
            if fill(&mut file, &mut data)? != data.len() {
                return Err(changed());
            }
            digest.add(&data);
            watch.done.fetch_add(CHUNK as u64, Ordering::Relaxed);
        }
        unchanged(&file, stamp, digest)
    }

    fn all(&self, cancel: &AtomicBool, watch: &Watch) -> io::Result<Look> {
        let (mut file, stamp) = self.open()?;
        let mut digest = Digest::default();
        let mut data = buffer(self.length());
        let mut length = 0;
        loop {
            if stopped(cancel) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let count = fill(&mut file, &mut data)?;
            digest.add(&data[..count]);
            length += count as u64;
            watch.done.fetch_add(count as u64, Ordering::Relaxed);
            if count < data.len() {
                break;
            }
        }
        if length != self.length() {
            return Err(changed());
        }
        unchanged(&file, stamp, digest)
    }
}

/// A program may have saved the file while it was being read.
fn unchanged(file: &fs::File, stamp: Stamp, digest: Digest) -> io::Result<Look> {
    if Stamp::new(&files::look(file)?) != stamp {
        return Err(changed());
    }
    Ok(Look {
        stamp,
        digest: digest.finish(),
    })
}

/// Keep the files that share `key` with another one. They stay in order.
fn shared<K: PartialEq>(files: Vec<Candidate>, key: impl Fn(&Candidate) -> K) -> Vec<Candidate> {
    let mut kept = Vec::with_capacity(files.len());
    let mut run: Vec<Candidate> = Vec::new();
    for file in files {
        if run.last().is_some_and(|last| key(last) != key(&file)) {
            if run.len() > 1 {
                kept.append(&mut run);
            }
            run.clear();
        }
        run.push(file);
    }
    if run.len() > 1 {
        kept.append(&mut run);
    }
    kept
}

/// Read every file on its own drive's threads. A file that can't be read
/// leaves the list and is counted.
fn read(
    files: &mut Vec<Candidate>,
    media: &[Medium],
    missed: &mut u64,
    cancel: &AtomicBool,
    work: impl Fn(&Candidate) -> io::Result<Look> + Sync,
) -> bool {
    let results = threads::map_lanes(
        media.to_vec(),
        files.len(),
        |index| files[index].lane,
        |index| {
            if stopped(cancel) {
                None
            } else {
                work(&files[index]).ok()
            }
        },
    );
    if stopped(cancel) {
        return false;
    }
    for (file, result) in files.iter_mut().zip(results) {
        *missed += u64::from(result.is_none());
        file.read = result;
    }
    files.retain(|file| file.read.is_some());
    true
}

/// Look for files with the same contents. `None` if it was cancelled.
pub(crate) fn search(
    search: &Search,
    private: &Private,
    cancel: &AtomicBool,
    watch: &Watch,
) -> Option<Found> {
    let least = search.least.max(1);
    let wanted = listing::Wanted {
        folders: &search.folders,
        least,
        shapes: true,
        movable: None,
        skip: &|path| private.named(path) || search.without.is(path),
    };
    let listing::Listing {
        trees,
        shapes,
        drives,
        mut lanes,
        mut missed,
        ..
    } = listing::list(&wanted, &watch.files, cancel)?;
    // In folders that can be equal every file counts, also the small ones.
    let protected = protected_directories().ok();
    let likely = match protected {
        Some(_) => folders::likely(&shapes, &search.folders),
        None => Vec::new(),
    };
    let inside = listing::Wanted {
        folders: &likely,
        least: 0,
        shapes: false,
        movable: protected.as_ref(),
        skip: &|_| false,
    };
    let inside = listing::list(&inside, &AtomicU64::new(0), cancel)?;
    let mut small = Vec::new();
    for (folder, files) in likely.iter().zip(&inside.trees) {
        let lane = lanes.drive(folder);
        let files = files.iter().filter(|file| file.length < least);
        small.extend(files.map(|file| (file.clone(), lane)));
    }
    let mut listed = Vec::new();
    let mut ids = HashSet::new();
    for (file, lane) in trees
        .into_iter()
        .zip(&drives)
        .flat_map(|(files, &lane)| files.into_iter().map(move |file| (file, lane)))
        .chain(small)
    {
        // Another name for the same file isn't a second copy.
        if ids.insert(file.id) {
            listed.push(Candidate {
                file,
                lane,
                read: None,
            });
        }
    }
    drop(ids);
    threads::sort(&mut listed, |a, b| {
        let size = b.length().cmp(&a.length());
        size.then_with(|| a.path().cmp(b.path()))
    });
    let mut files = shared(listed, Candidate::length);
    // Neighbours on the drive come one after the other.
    files.sort_by(|a, b| a.path().cmp(b.path()));
    let length = |file: &Candidate| {
        if file.sampled(search.samples) {
            SAMPLES * CHUNK as u64
        } else {
            file.length()
        }
    };
    // How much there is to read. Few of the larger files need more than their
    // edges, but which ones do isn't known yet.
    let edges: u64 = files.iter().map(Candidate::effort).sum();
    let rest = |files: &[Candidate]| -> u64 {
        let large = files.iter().filter(|file| !file.small());
        large.fold(0, |sum, file| sum.saturating_add(length(file)))
    };
    let whole = edges.saturating_add(rest(&files));
    watch.total.store(whole, Ordering::Relaxed);
    if !read(&mut files, &lanes.media, &mut missed, cancel, |file| {
        let look = file.edges();
        watch.done.fetch_add(file.effort(), Ordering::Relaxed);
        look
    }) {
        return None;
    }
    let digest = |file: &Candidate| (file.length(), file.read.as_ref().map(|look| look.digest));
    let same = |files: Vec<Candidate>| {
        let mut files = files;
        files.sort_by(|a, b| {
            let size = b.length().cmp(&a.length());
            size.then(digest(a).1.cmp(&digest(b).1))
        });
        shared(files, digest)
    };
    let (small, mut large): (Vec<_>, Vec<_>) = same(files).into_iter().partition(Candidate::small);
    let total = edges.saturating_add(rest(&large));
    watch.total.store(total, Ordering::Relaxed);
    large.sort_by(|a, b| a.path().cmp(b.path()));
    if !read(&mut large, &lanes.media, &mut missed, cancel, |file| {
        if file.sampled(search.samples) {
            file.samples(cancel, watch)
        } else {
            file.all(cancel, watch)
        }
    }) {
        return None;
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut known = HashMap::new();
    let mut last = None;
    for file in small.into_iter().chain(same(large)) {
        let key = digest(&file);
        let probable = file.sampled(search.samples);
        let (file, Some(look)) = (file.file, file.read) else {
            continue;
        };
        let linked = look.stamp.names > 1;
        known.insert(
            file.id,
            folders::Known {
                digest: look.digest,
                probable,
                linked,
            },
        );
        if file.length < least {
            continue;
        }
        let bytes = file.bytes;
        let twin = Twin::new(file.path, look.stamp, linked);
        match groups.last_mut() {
            Some(group) if last == Some(key) => {
                // One of them can have holes where the others have zeros.
                group.bytes = group.bytes.min(bytes);
                group.twins.push(twin);
            }
            _ => groups.push(Group::new(bytes, probable, vec![twin])),
        }
        last = Some(key);
    }
    let groups = groups
        .into_iter()
        .map(|group| Group::new(group.bytes, group.probable, group.twins))
        .collect();
    let folders = folders::Folders {
        chosen: &search.folders,
        shapes: &shapes,
        likely: &likely,
        files: &inside.trees,
        fixed: &inside.fixed,
    };
    let folders = folders.equal(&known);
    Some(Found::new(groups, folders, watch.files(), missed))
}

/// Compare two open files to the last byte.
fn equal(mut a: &fs::File, mut b: &fs::File, bytes: u64, cancel: &AtomicBool) -> io::Result<bool> {
    a.seek(SeekFrom::Start(0))?;
    b.seek(SeekFrom::Start(0))?;
    let (mut left, mut right) = (buffer(bytes), buffer(bytes));
    loop {
        if stopped(cancel) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = fill(&mut a, &mut left)?;
        if fill(&mut b, &mut right)? != count || left[..count] != right[..count] {
            return Ok(false);
        }
        if count < left.len() {
            return Ok(true);
        }
    }
}

/// A copy that stays. Linux holds off programs that want to write to it.
struct Kept<'a> {
    path: &'a Path,
    stamp: Stamp,
    file: fs::File,
}

impl Kept<'_> {
    /// Whether it is still as it was compared. A program that waits for a long
    /// time gets to write after all.
    fn check(&self) -> io::Result<()> {
        let now = Stamp::new(&files::look(&self.file)?);
        let there = look(self.path)?;
        if now == self.stamp && there == self.stamp {
            Ok(())
        } else {
            Err(changed())
        }
    }
}

/// Hold a copy that stays, after making sure that it still has the same
/// contents as the file that goes. For a link, both have to be on one drive.
fn keeper<'a>(
    going: &fs::File,
    stamp: &Stamp,
    staying: &'a [Twin],
    link: bool,
    cancel: &AtomicBool,
) -> io::Result<Result<Kept<'a>, Explanation>> {
    let mut reason = GONE;
    for twin in staying {
        let Some(expected) = twin
            .stamp
            .as_ref()
            .filter(|other| other.id != stamp.id && (!link || other.id.beside(&stamp.id)))
        else {
            continue;
        };
        let Ok((file, now)) = fs_guard::read(&twin.path, Some(Peace::Unwritten)) else {
            continue;
        };
        if now != *expected || now.length != stamp.length {
            continue;
        }
        if equal(going, &file, stamp.length, cancel)? {
            let kept = Kept {
                path: &twin.path,
                stamp: now,
                file,
            };
            kept.check()?;
            return Ok(Ok(kept));
        }
        reason = DIFFERENT;
    }
    Ok(Err(reason))
}

/// Open a copy that goes, and make sure that it is the one that was found and
/// that no program uses it. Nobody can write to it from here on.
fn hold(
    twin: &Twin,
    failed: impl Fn(io::Error) -> Explanation,
) -> Result<(fs::File, Stamp), Explanation> {
    let (Some(expected), false) = (&twin.stamp, twin.stays()) else {
        return Err(CHANGED);
    };
    drop(again(twin, expected).map_err(&failed)?);
    let (file, now) = fs_guard::read(&twin.path, Some(Peace::Unwritten)).map_err(&failed)?;
    if now != *expected {
        return Err(CHANGED);
    }
    Ok((file, now))
}

/// Hold a copy that is about to go.
fn again(twin: &Twin, expected: &Stamp) -> io::Result<Held> {
    let held = take(&twin.path)?;
    if held.stamp() != expected || !held.stamp().ordinary {
        return Err(changed());
    }
    Ok(held)
}

/// Move one copy to the Trash. If its drive has none, `ask` decides whether it
/// is deleted instead.
fn retire(
    twin: &Twin,
    staying: &[Twin],
    cancel: &AtomicBool,
    transfer: impl FnOnce(&Path, &Held) -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> Result<Retired, Explanation> {
    let failed = |error: io::Error| trashing::failure(&error, cancel);
    let (file, now) = hold(twin, failed)?;
    let kept = keeper(&file, &now, staying, false, cancel).map_err(failed)??;
    drop(file);
    let held = again(twin, &now).map_err(failed)?;
    kept.check().map_err(|_| GONE)?;
    retire_file(&twin.path, &held, cancel, transfer, ask).map_err(failed)
}

/// Give the file that stays another name in place of the one at `path`. That
/// happens in one step, so there is a complete file with this name at any time.
fn put_link(kept: &Kept, path: &Path) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let folder = path.parent().ok_or_else(changed)?;
    let mut tries = 0;
    let new = loop {
        let number = SERIAL.fetch_add(1, Ordering::Relaxed);
        let new = folder.join(format!(
            "~SpaceClarity-{:x}-{number:x}.tmp",
            std::process::id()
        ));
        match fs::hard_link(kept.path, &new) {
            Ok(()) => break new,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 20 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    // Another program can put a file with the same name there at any time.
    let same = look(&new).map(|now| now.id == kept.stamp.id);
    match same {
        Ok(true) => fs::rename(&new, path),
        Ok(false) => Err(changed()),
        Err(e) => Err(e),
    }
    .inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

const SYMBOLIC_FAILED: Explanation = (
    "The symbolic link could not be created.",
    "Check the folder’s permissions and whether its drive can have links. The copy was kept.",
);

/// The link is made beside the copy first, so a failure leaves that as it is.
/// Nothing follows it while it is checked or discarded.
fn put_symbolic(kept: &Kept, path: &Path, expected: &Stamp, cancel: &AtomicBool) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let folder = path.parent().ok_or_else(changed)?;
    if !catalog::local_volume(kept.path) || !catalog::local_volume(path) {
        return Err(changed());
    }
    let mut tries = 0;
    let new = loop {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let new = folder.join(format!(
            "~SpaceClarity-{:x}-{serial:x}.link",
            std::process::id()
        ));
        match std::os::unix::fs::symlink(kept.path, &new) {
            Ok(()) => break new,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 20 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    let our_link = || fs::read_link(&new).is_ok_and(|target| target == kept.path);
    let commit = || {
        let copy = take(path)?;
        if copy.stamp() != expected || !our_link() || stopped(cancel) {
            return Err(changed());
        }
        // Atomic replacement only. Never unlink the destination first.
        fs::rename(&new, path)
    };
    commit().inspect_err(|_| {
        if our_link() {
            let _ = fs::remove_file(&new);
        }
    })
}

/// Replace one copy with a hard link to one that stays. Returns that one as it
/// is now.
fn merge(
    twin: &Twin,
    staying: &[Twin],
    symbolic: bool,
    cancel: &AtomicBool,
) -> Result<Twin, Explanation> {
    let failed = |error: io::Error| {
        if stopped(cancel) {
            CANCELLED
        } else if error.kind() == io::ErrorKind::TooManyLinks {
            TOO_MANY_NAMES
        } else if matches!(
            error.raw_os_error(),
            Some(libc::EPERM | libc::EOPNOTSUPP | libc::EXDEV)
        ) {
            NO_LINKS
        } else {
            file_failure(&error)
        }
    };
    let (file, now) = hold(twin, failed)?;
    // A symbolic link must point at the exact reviewed target, even if
    // another matching copy remains. Hard links may use any keeper on the
    // drive.
    let targets = if symbolic {
        staying.get(..1).ok_or(GONE)?
    } else {
        staying
    };
    let kept = keeper(&file, &now, targets, !symbolic, cancel).map_err(failed)??;
    drop(file);
    if stopped(cancel) {
        return Err(CANCELLED);
    }
    if symbolic {
        put_symbolic(&kept, &twin.path, &now, cancel).map_err(|_| {
            if stopped(cancel) {
                CANCELLED
            } else {
                SYMBOLIC_FAILED
            }
        })?;
        // Keep this file out of subsequent selections in the current session.
        return Ok(targets[0].linked(Some(kept.stamp.clone())));
    }
    // All names of a file have the same owner and permissions.
    let rights = |path: &Path| fs_guard::full_look(path).map(|look| look.rights());
    if rights(kept.path).map_err(failed)? != rights(&twin.path).map_err(failed)? {
        return Err(OTHER_RIGHTS);
    }
    drop(again(twin, &now).map_err(failed)?);
    kept.check().map_err(|_| GONE)?;
    put_link(&kept, &twin.path).map_err(failed)?;
    let stamp = files::look(&kept.file).map(|look| Stamp::new(&look)).ok();
    let stays = staying
        .iter()
        .find(|twin| twin.path == kept.path)
        .ok_or(CHANGED)?;
    Ok(stays.linked(stamp))
}

/// Tell the window how many files there are to work on.
fn prepare(choices: &[Choice], progress: &Progress) -> u64 {
    let files = |choice: &Choice| choice.going.len() as u64 * choice.files();
    let total = choices.iter().map(files).sum();
    progress.prepare([(GROUP, total)]);
    total
}

/// Show the name of the copy in hand.
fn begin(twin: &Twin, progress: &Progress) {
    let leaf = twin.path.file_name().unwrap_or_default().to_string_lossy();
    progress.start(GROUP, &safe_display(&leaf));
}

/// Move the chosen copies to the Trash. Also returns the files that
/// are no longer where they were.
pub(crate) fn trash(
    choices: &[Choice],
    cancel: &Arc<AtomicBool>,
    progress: &Progress,
    confirm: fn(&str) -> bool,
) -> (Outcome, HashSet<PathBuf>) {
    let ask = |twin: &Twin, choice: &Choice, error: &io::Error| {
        platform::ask_without_trash(error, &twin.path, choice.bytes, choice.inside > 0, confirm)
    };
    trash_with(
        choices,
        cancel,
        progress,
        trashing::move_file,
        &trashing::move_folder,
        ask,
    )
}

fn trash_with(
    choices: &[Choice],
    cancel: &Arc<AtomicBool>,
    progress: &Progress,
    transfer: impl Fn(&Path, &Held) -> io::Result<()>,
    transfer_folder: whole::Transfer<'_>,
    ask: impl Fn(&Twin, &Choice, &io::Error) -> bool,
) -> (Outcome, HashSet<PathBuf>) {
    let mut out = Outcome::default();
    let mut gone = HashSet::new();
    prepare(choices, progress);
    let mut finished = 0;
    // One at a time, because each can lead to a question.
    for (choice, twin) in choices
        .iter()
        .flat_map(|choice| choice.going.iter().map(move |twin| (choice, twin)))
    {
        let name = || twin.path.to_string_lossy().into_owned();
        if stopped(cancel) {
            out.skip(name(), CANCELLED);
            continue;
        }
        begin(twin, progress);
        let ask = |error: &io::Error| ask(twin, choice, error);
        let retired = if choice.inside > 0 {
            let watch = (cancel, progress);
            folders::retire(twin, &choice.staying, watch, transfer_folder, ask)
        } else {
            retire(twin, &choice.staying, cancel, &transfer, ask)
        };
        match retired {
            Ok(retired) => retired.record(&twin.path, &mut out, &mut gone),
            Err(explanation) => out.skip(name(), explanation),
        }
        finished += choice.files();
        if !stopped(cancel) {
            progress.finish_location(finished, 0);
        }
    }
    if out.trashed_files > 0 {
        out.messages
            .push(t("{} file(s) moved to the Trash.").replacen(
                "{}",
                &crate::Core::number(out.trashed_files.into()),
                1,
            ));
    }
    (out, gone)
}

/// What came of replacing copies with hard links.
#[derive(Default)]
pub(crate) struct Merged {
    pub(crate) outcome: Outcome,
    /// The copies that are only other names now.
    pub(crate) gone: HashSet<PathBuf>,
    /// The files that they lead to, as they are now.
    linked: Linked,
}

impl Merged {
    /// Fictional files that got more names.
    pub(crate) fn demo(outcome: Outcome, gone: HashSet<PathBuf>, linked: Vec<PathBuf>) -> Self {
        Self {
            outcome,
            gone,
            linked: linked.into_iter().map(|path| (path, None)).collect(),
        }
    }
}

/// Replace the chosen copies with hard links to one that stays on the drive.
pub(crate) fn link(choices: &[Choice], cancel: &AtomicBool, progress: &Progress) -> Merged {
    let total = prepare(choices, progress);
    let choices: Vec<_> = choices
        .iter()
        .filter(|choice| !choice.going.is_empty())
        .collect();
    let mut lanes = Lanes::default();
    let drives: Vec<_> = choices
        .iter()
        .map(|choice| lanes.drive(&choice.going[0].path))
        .collect();
    let results = threads::map_lanes(
        lanes.media,
        choices.len(),
        |index| drives[index],
        |index| link_one(choices[index], cancel, progress),
    );
    let mut merged = Merged::default();
    let mut done = Repacked::none(Change::Linked);
    for (choice, (results, linked)) in choices.into_iter().zip(results) {
        for (twin, result) in choice.going.iter().zip(results) {
            match result {
                Ok(()) => {
                    merged.gone.insert(twin.path.clone());
                    done.files += 1;
                    done.bytes = done.bytes.saturating_add(choice.bytes);
                }
                Err(explanation) => {
                    let name = twin.path.to_string_lossy().into_owned();
                    merged.outcome.skip(name, explanation);
                }
            }
        }
        merged.linked.extend(linked);
    }
    if !stopped(cancel) {
        progress.finish_location(total, 0);
    }
    merged.outcome.repacked = Some(done);
    merged
}

/// The files that got more names, as they are now.
type Linked = HashMap<PathBuf, Option<Stamp>>;

/// Replace the copies of one file, one after the other: every link changes
/// something about the file that stays. Returns what came of each.
fn link_one(
    choice: &Choice,
    cancel: &AtomicBool,
    progress: &Progress,
) -> (Vec<Result<(), Explanation>>, Linked) {
    let mut linked = Linked::new();
    let results = choice
        .going
        .iter()
        .map(|twin| {
            if stopped(cancel) {
                return Err(CANCELLED);
            }
            begin(twin, progress);
            let staying: Vec<_> = choice
                .staying
                .iter()
                .map(|twin| match linked.get(&twin.path) {
                    Some(stamp) => twin.linked(stamp.clone()),
                    None => twin.clone(),
                })
                .collect();
            let result = merge(twin, &staying, choice.symbolic, cancel);
            if !stopped(cancel) {
                progress.advance(1);
            }
            let kept = result?;
            linked.insert(kept.path, kept.stamp);
            Ok(())
        })
        .collect();
    (results, linked)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use crate::Core::threads::with_threads;

    fn nothing_private() -> Private {
        Private {
            folders: Vec::new(),
            tops: Vec::new(),
        }
    }

    /// What a file of this length takes up on the drive.
    fn disk(length: usize) -> u64 {
        length.next_multiple_of(4096) as u64
    }

    fn find(folders: Vec<PathBuf>, least: u64) -> Found {
        sample(folders, least, false)
    }

    fn sample(folders: Vec<PathBuf>, least: u64, samples: bool) -> Found {
        let search_for = Search {
            folders,
            least,
            samples,
            without: Default::default(),
        };
        search(
            &search_for,
            &nothing_private(),
            &AtomicBool::new(false),
            &Watch::default(),
        )
        .unwrap()
    }

    fn extra(groups: &[Group]) -> u64 {
        groups.iter().map(Group::extra).sum()
    }

    fn names(found: &Found) -> Vec<Vec<String>> {
        found
            .groups
            .iter()
            .map(|group| {
                let mut names: Vec<_> = group
                    .twins
                    .iter()
                    .map(|twin| {
                        twin.path
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                names.sort();
                names
            })
            .collect()
    }

    fn data(seed: u8, length: usize) -> Vec<u8> {
        (0..length)
            .map(|i| (i / 7) as u8 ^ (i >> 11) as u8 ^ seed)
            .collect()
    }

    #[test]
    fn digest_matches_the_published_function() {
        // Reference results of MurmurHash3_x64_128 with seed 0.
        for (text, expected) in [
            ("", 0),
            ("hello", 0xcbd8_a7b3_41bd_9b02_5b1e_906a_48ae_1d19),
            (
                "The quick brown fox jumps over the lazy dog",
                0xe34b_bc7b_bc07_1b6c_7a43_3ca9_c49a_9347,
            ),
        ] {
            let mut digest = Digest::default();
            digest.add(text.as_bytes());
            assert_eq!(digest.finish(), expected, "{text}");
        }
        // Parts of a file give the same result as the whole of it.
        let whole = data(3, 1000);
        let mut one = Digest::default();
        one.add(&whole);
        let mut parts = Digest::default();
        for part in whole.chunks(160) {
            parts.add(part);
        }
        assert_eq!(one.finish(), parts.finish());
    }

    #[test]
    fn only_files_with_the_same_contents_are_grouped() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::create_dir_all(root.join("a/b")).unwrap();
        let large = 3 * CHUNK + 17;
        fs::write(root.join("one.bin"), data(1, large)).unwrap();
        fs::write(root.join("a/two.bin"), data(1, large)).unwrap();
        // The same size and the same edges, but one byte differs in between.
        let mut close = data(1, large);
        close[CHUNK + 5] ^= 1;
        fs::write(root.join("a/close.bin"), &close).unwrap();
        fs::write(root.join("small"), data(2, 900)).unwrap();
        fs::write(root.join("a/b/small copy"), data(2, 900)).unwrap();
        fs::write(root.join("a/b/other"), data(4, 900)).unwrap();
        fs::write(root.join("empty"), "").unwrap();
        fs::write(root.join("a/empty"), "").unwrap();
        for threads in [1, 2, 5] {
            with_threads(threads, || {
                let found = find(vec![root.clone()], 0);
                assert_eq!(
                    names(&found),
                    [vec!["one.bin", "two.bin"], vec!["small", "small copy"]]
                );
                assert_eq!((found.files, found.missed), (8, 0));
                assert_eq!(extra(&found.listed(false)), disk(large) + disk(900));
                assert_eq!(names(&find(vec![root.clone()], 1000)).len(), 1);
            });
        }
    }

    #[test]
    fn one_file_reached_twice_is_not_a_duplicate() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::create_dir(root.join("inside")).unwrap();
        fs::write(root.join("inside/file"), data(1, 5000)).unwrap();
        // The second folder is part of the first.
        let found = find(vec![root.clone(), root.join("inside")], 0);
        assert!(found.groups.is_empty());
        // Neither is another name for it.
        fs::hard_link(root.join("inside/file"), root.join("link")).unwrap();
        let found = find(vec![root.clone()], 0);
        assert!(found.groups.is_empty() && found.missed == 0);
        // Beside a real copy, the file with several names stays: nothing is
        // freed if one of them goes.
        fs::write(root.join("copy"), data(1, 5000)).unwrap();
        let found = find(vec![root.clone()], 0);
        assert_eq!((found.groups.len(), found.missed), (1, 0));
        let group = &found.groups[0];
        assert_eq!(group.twins.len(), 2);
        for each_drive in [false, true] {
            let extras = group.extras(each_drive);
            assert_eq!(extras.len(), 1);
            assert!(group.twins[extras[0]].path.ends_with("copy"));
        }
    }

    #[test]
    fn places_of_programs_are_never_searched() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let folders = [
            "AppData/Local",
            "steamapps",
            "Kept",
            "Mine",
            "Mine/Out",
            ".config",
            "usr",
        ];
        for folder in folders {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("file"), data(1, 5000)).unwrap();
        }
        fs::write(root.join("file"), data(1, 5000)).unwrap();
        let private = Private {
            folders: vec![root.join("Kept")],
            // As if it were the top of a drive with another system on it.
            tops: vec![root.clone()],
        };
        let found = search(
            &Search {
                folders: vec![root.clone()],
                least: 0,
                samples: false,
                without: catalog::LeftOut::new(&[root.join("Mine/Out").display().to_string()]),
            },
            &private,
            &AtomicBool::new(false),
            &Watch::default(),
        )
        .unwrap();
        assert_eq!(found.groups.len(), 1);
        let mut paths: Vec<_> = found.groups[0].twins.iter().map(Twin::path).collect();
        paths.sort();
        assert_eq!(paths, [root.join("Mine/file"), root.join("file")]);
        assert!(private.covers(&root.join("Kept/deeper/still")));
        assert!(private.covers(&root.join("Mine/.git/objects")));
        assert!(private.covers(&root.join("Windows/System32")));
        // Linux tells small letters from capital ones.
        for name in ["kept", "Mine", "Mine/usr", "Mine/Windows"] {
            assert!(!private.covers(&root.join(name)), "{name}");
        }
    }

    #[test]
    fn a_cancelled_search_has_no_result() {
        let fixture = Fixture::new();
        let place = Search {
            folders: vec![fixture.0.clone()],
            least: 0,
            samples: false,
            without: Default::default(),
        };
        let stop = AtomicBool::new(true);
        assert!(search(&place, &nothing_private(), &stop, &Watch::default()).is_none());
    }

    #[test]
    fn suggestions_always_leave_a_copy_and_never_touch_a_read_only_one() {
        let found = Found::demo(
            vec![
                (
                    0,
                    10,
                    vec![("b", 5, false), ("a", 9, false), ("c", 1, false)],
                ),
                (0, 7, vec![("d", 5, false), ("e", 1, true), ("f", 3, false)]),
                (0, 1, vec![("g", 5, true), ("h", 1, true)]),
                (0, 99, vec![("alone", 1, false)]),
                (0, 50, Vec::new()),
            ],
            9,
            false,
        );
        let picked = |group: usize| {
            let group = &found.groups[group];
            let extras = group.extras(false).into_iter();
            extras
                .map(|i| group.twins[i].path.to_str().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(found.groups.len(), 3);
        assert_eq!(picked(0), ["b", "c"]);
        assert_eq!(picked(1), ["d", "f"]);
        assert!(picked(2).is_empty());
        assert_eq!(extra(&found.groups), 20 + 14 + 1);
        let left = found.without(&["b", "c", "d"].map(PathBuf::from).into());
        assert_eq!(left.groups.len(), 2);
        assert_eq!(left.groups[0].twins.len(), 2);
    }

    /// Two copies, one of them chosen.
    fn pair(root: &Path, length: usize) -> Choice {
        fs::write(root.join("stays"), data(1, length)).unwrap();
        fs::write(root.join("goes"), data(1, length)).unwrap();
        let mut found = find(vec![root.to_owned()], 0);
        let group = found.groups.remove(0);
        let (going, staying) = group
            .twins
            .into_iter()
            .partition(|twin| twin.path.ends_with("goes"));
        Choice {
            symbolic: false,
            bytes: group.bytes,
            inside: group.inside,
            going,
            staying,
        }
    }

    /// Changes a file some time after it was found. Two writes in a row can get
    /// the same time from Linux, and then only the contents tell them apart.
    fn edit(path: &Path, contents: &[u8]) {
        fs::write(path, contents).unwrap();
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(9);
        file.set_modified(later).unwrap();
    }

    fn run(
        choice: &Choice,
        transfer: impl Fn(&Path, &Held) -> io::Result<()>,
        ask: impl Fn(&Twin, &Choice, &io::Error) -> bool,
    ) -> (Outcome, HashSet<PathBuf>) {
        let choices = std::slice::from_ref(choice);
        let stop = Arc::new(AtomicBool::new(false));
        let folder: whole::Transfer<'_> = &|_, _, _| panic!("no folder was chosen");
        trash_with(choices, &stop, &Progress::default(), transfer, folder, ask)
    }

    fn unasked(_: &Twin, _: &Choice, _: &io::Error) -> bool {
        panic!("nothing to ask")
    }

    #[test]
    fn a_copy_only_goes_while_an_equal_one_stays() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let choice = pair(root, 2 * CHUNK + 5);
        let moved = |path: &Path, _: &Held| fs::rename(path, root.join("bin"));
        let (out, gone) = run(&choice, moved, unasked);
        assert_eq!((out.removed, out.trashed_files, out.skipped), (1, 1, 0));
        assert_eq!(out.trashed_bytes, disk(2 * CHUNK + 5));
        assert_eq!(out.bytes, 0);
        assert_eq!(gone, [root.join("goes")].into());
        assert!(root.join("stays").exists() && !root.join("goes").exists());
    }

    #[test]
    fn a_copy_stays_if_the_other_one_changed_or_is_gone() {
        let never = |_: &Path, _: &Held| panic!("must not be moved");
        for change in ["edited", "deleted", "same time"] {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let mut choice = pair(root, 9000);
            let stays = root.join("stays");
            match change {
                "deleted" => fs::remove_file(&stays).unwrap(),
                _ => {
                    let mut other = data(1, 9000);
                    other[4000] ^= 8;
                    edit(&stays, &other);
                }
            }
            if change == "same time" {
                // A program can put the old time back after it changed a file.
                choice.staying[0].stamp = Some(look(&stays).unwrap());
            }
            let (out, gone) = run(&choice, never, unasked);
            assert_eq!((out.removed, out.skipped), (0, 1), "{change}");
            let reason = if change == "same time" {
                DIFFERENT
            } else {
                GONE
            };
            assert_eq!(out.skips[0].reason, reason.0, "{change}");
            assert!(gone.is_empty() && root.join("goes").exists());
        }
    }

    #[test]
    fn a_changed_copy_is_left_alone() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let choice = pair(root, 9000);
        fs::write(root.join("goes"), data(2, 9001)).unwrap();
        let never = |_: &Path, _: &Held| panic!("must not be moved");
        let (out, gone) = run(&choice, never, unasked);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(out.skips[0].reason, CHANGED.0);
        assert!(gone.is_empty() && root.join("goes").exists());
    }

    #[test]
    fn a_copy_without_a_trash_is_only_deleted_after_consent() {
        let none = |_: &Path, _: &Held| Err(platform::no_trash_error());
        for consent in [false, true] {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let choice = pair(root, 9000);
            let (out, gone) = run(&choice, none, |twin, choice, _| {
                assert!(twin.path.ends_with("goes") && choice.bytes == disk(9000));
                consent
            });
            assert_eq!(out.trashed_files, 0);
            assert_eq!(out.bytes, if consent { disk(9000) } else { 0 });
            assert_eq!(gone.len(), usize::from(consent));
            assert_eq!(root.join("goes").exists(), !consent);
            assert!(root.join("stays").exists());
        }
    }

    #[test]
    fn a_stop_accounts_for_every_chosen_copy() {
        let fixture = Fixture::new();
        let choice = pair(&fixture.0, 9000);
        let stop = Arc::new(AtomicBool::new(true));
        let never = |_: &Path, _: &Held| panic!("must not be moved");
        let folder: whole::Transfer<'_> = &|_, _, _| panic!("must not be moved");
        let choices = std::slice::from_ref(&choice);
        let progress = Progress::default();
        let (out, gone) = trash_with(choices, &stop, &progress, never, folder, unasked);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert_eq!(out.skips[0].reason, CANCELLED.0);
        assert!(gone.is_empty());
    }

    #[test]
    fn demo_files_never_lead_to_real_ones() {
        let fixture = Fixture::new();
        let real = fixture.0.join("file");
        fs::write(&real, data(1, 100)).unwrap();
        let twin = Twin {
            path: real.clone(),
            since: SystemTime::now(),
            fixed: false,
            linked: false,
            stamp: None,
        };
        let choice = Choice {
            symbolic: false,
            bytes: 100,
            inside: 0,
            going: vec![twin.clone()],
            staying: vec![twin],
        };
        let never = |_: &Path, _: &Held| panic!("must not be moved");
        let (out, _) = run(&choice, never, unasked);
        assert_eq!((out.removed, out.skipped), (0, 1));
        assert!(real.exists());
    }

    /// One file stays, and every other one is chosen.
    fn choose(found: &Found, stays: &str) -> Choice {
        let group = &found.groups[0];
        let (staying, going) = group
            .twins
            .iter()
            .cloned()
            .partition(|twin| twin.path.ends_with(stays));
        Choice {
            symbolic: false,
            bytes: group.bytes,
            inside: group.inside,
            going,
            staying,
        }
    }

    fn merge_all(choice: &Choice) -> Merged {
        let choices = std::slice::from_ref(choice);
        link(choices, &AtomicBool::new(false), &Progress::default())
    }

    fn id(path: &Path) -> Identity {
        look(path).unwrap().id
    }

    fn files(root: &Path) -> usize {
        fs::read_dir(root).unwrap().count()
    }

    #[test]
    fn copies_become_other_names_for_the_one_that_stays() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let contents = data(1, CHUNK + 9);
        for name in ["a", "b", "c"] {
            fs::write(root.join(name), &contents).unwrap();
        }
        let before = fs::metadata(root.join("a")).unwrap();
        let found = find(vec![root.clone()], 0);
        let merged = merge_all(&choose(&found, "a"));
        let done = merged.outcome.repacked.unwrap();
        assert_eq!((done.change, done.files), (Change::Linked, 2));
        assert_eq!(
            (done.bytes, merged.outcome.skipped),
            (2 * disk(contents.len()), 0)
        );
        assert_eq!(merged.outcome.removed, 0);
        assert_eq!(merged.gone, ["b", "c"].map(|name| root.join(name)).into());
        // All names are there, nothing else is, and they lead to one file.
        assert_eq!(files(root), 3);
        for name in ["a", "b", "c"] {
            assert_eq!(id(&root.join(name)), id(&root.join("a")));
            assert_eq!(fs::read(root.join(name)).unwrap(), contents);
        }
        let after = fs::metadata(root.join("a")).unwrap();
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        assert!(found.after(&merged).groups.is_empty());
        assert!(find(vec![root.clone()], 0).groups.is_empty());
        // Another copy can be replaced as well, also from an older list.
        fs::write(root.join("d"), &contents).unwrap();
        let mut old = found.after(&merged);
        let new = find(vec![root.clone()], 0);
        old.groups.clone_from(&new.groups);
        let choice = choose(&old, "d");
        assert!(choice.going[0].stays());
        let refused = merge_all(&choice);
        assert_eq!(refused.outcome.skips[0].reason, CHANGED.0);
        let going = new.groups[0].extras(true);
        assert_eq!(going.len(), 1);
        let choice = Choice {
            symbolic: false,
            bytes: new.groups[0].bytes,
            inside: 0,
            going: vec![new.groups[0].twins[going[0]].clone()],
            staying: vec![new.groups[0].twins[1 - going[0]].clone()],
        };
        assert_eq!(merge_all(&choice).outcome.repacked.unwrap().files, 1);
        assert_eq!(id(&root.join("d")), id(&root.join("a")));
        assert_eq!(files(root), 4);
    }

    #[test]
    fn many_groups_are_linked_at_once_with_the_same_result() {
        for threads in [1, 2, 8] {
            let fixture = Fixture::new();
            let root = &fixture.0;
            for group in 0..12u8 {
                for copy in ["a", "b", "c"] {
                    let bytes = data(group, 5000 + usize::from(group));
                    fs::write(root.join(format!("{copy}{group}")), bytes).unwrap();
                }
            }
            let found = find(vec![root.clone()], 0);
            assert_eq!(found.groups.len(), 12);
            let mut choices: Vec<_> = (0..12)
                .map(|group| {
                    let twins = &found.groups[group].twins;
                    Choice {
                        symbolic: false,
                        bytes: found.groups[group].bytes,
                        inside: 0,
                        going: twins[1..].to_vec(),
                        staying: twins[..1].to_vec(),
                    }
                })
                .collect();
            // A group without copies to replace, and one whose copy changed.
            choices[3].going.clear();
            fs::write(&choices[5].going[0].path, "new").unwrap();
            let progress = Progress::default();
            let go = AtomicBool::new(false);
            let merged = with_threads(threads, || link(&choices, &go, &progress));
            let done = merged.outcome.repacked.unwrap();
            assert_eq!((done.files, merged.outcome.skipped), (21, 1));
            assert_eq!(merged.outcome.skips[0].reason, CHANGED.0);
            assert_eq!((merged.gone.len(), merged.linked.len()), (21, 11));
            let state = progress.snapshot();
            assert_eq!((state.finished, state.total), (22, 22));
            for (group, choice) in choices.iter().enumerate() {
                for twin in choice.going.iter().filter(|_| group != 5) {
                    assert_eq!(id(&twin.path), id(&choice.staying[0].path));
                }
            }
            assert_eq!(files(root), 36);
        }
    }

    #[test]
    fn a_copy_is_only_replaced_by_an_equal_file_that_did_not_change() {
        for change in ["edited", "deleted", "same time", "going"] {
            let fixture = Fixture::new();
            let root = &fixture.0;
            let mut choice = pair(root, 9000);
            let stays = root.join("stays");
            let goes = root.join("goes");
            let mut other = data(1, 9000);
            other[4000] ^= 8;
            match change {
                "deleted" => fs::remove_file(&stays).unwrap(),
                "going" => fs::write(&goes, data(2, 9001)).unwrap(),
                _ => edit(&stays, &other),
            }
            if change == "same time" {
                choice.staying[0].stamp = Some(look(&stays).unwrap());
            }
            let contents = fs::read(&goes).unwrap();
            let count = files(root);
            let merged = merge_all(&choice);
            let reason = match change {
                "same time" => DIFFERENT,
                "going" => CHANGED,
                _ => GONE,
            };
            assert_eq!(merged.outcome.skipped, 1, "{change}");
            assert_eq!(merged.outcome.skips[0].reason, reason.0, "{change}");
            assert_eq!(
                merged.outcome.repacked,
                Some(Repacked::none(Change::Linked))
            );
            assert!(merged.gone.is_empty());
            assert_eq!(fs::read(&goes).unwrap(), contents, "{change}");
            assert_eq!(files(root), count, "{change}");
        }
        let fixture = Fixture::new();
        let choices = [pair(&fixture.0, 9000)];
        let merged = link(&choices, &AtomicBool::new(true), &Progress::default());
        assert_eq!(merged.outcome.skips[0].reason, CANCELLED.0);
        assert_ne!(id(&fixture.0.join("goes")), id(&fixture.0.join("stays")));
    }

    #[test]
    fn a_copy_with_other_permissions_or_in_use_is_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let root = &fixture.0;
        let choice = pair(root, 9000);
        let goes = root.join("goes");
        fs::set_permissions(&goes, fs::Permissions::from_mode(0o755)).unwrap();
        let merged = merge_all(&choice);
        assert_eq!(merged.outcome.skips[0].reason, OTHER_RIGHTS.0);
        assert_ne!(id(&goes), id(&root.join("stays")));
        let mode = fs::metadata(root.join("stays")).unwrap().permissions();
        fs::set_permissions(&goes, mode).unwrap();
        let reader = fs::File::open(&goes).unwrap();
        let tells = files::keep_to_oneself(&reader, Peace::Unwritten).unwrap();
        if tells.is_some() {
            let busy = merge_all(&choice);
            assert_eq!(busy.outcome.skips[0].reason, "The file is in use.");
        }
        drop(reader);
        assert_eq!(merge_all(&choice).outcome.repacked.unwrap().files, 1);
    }

    #[test]
    fn samples_find_probable_copies_that_are_compared_before_one_goes() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        // Files of zeros, with a few bytes at some places.
        let write = |name: &str, places: &[(u64, u8)]| {
            use std::io::Write;
            let mut file = fs::File::create(root.join(name)).unwrap();
            file.set_len(SAMPLED + 1).unwrap();
            for &(place, byte) in places {
                file.seek(SeekFrom::Start(place)).unwrap();
                file.write_all(&[byte; 3]).unwrap();
            }
        };
        const MIB: u64 = 1 << 20;
        write("a", &[(0, 1), (10 * MIB, 5)]);
        write("b", &[(0, 1), (10 * MIB, 6)]);
        // This one differs where a sample is.
        write("c", &[(0, 1), (10 * MIB, 5), (21 * MIB + 9000, 7)]);
        let watch = Watch::default();
        let search_for = Search {
            folders: vec![root.clone()],
            least: 0,
            samples: true,
            without: Default::default(),
        };
        let stop = AtomicBool::new(false);
        let found = search(&search_for, &nothing_private(), &stop, &watch).unwrap();
        assert_eq!(names(&found), [["a", "b"]]);
        assert!(found.groups[0].probable);
        assert_eq!(
            watch.total.load(Ordering::Relaxed),
            3 * (4 * EDGE as u64 + SAMPLES * CHUNK as u64)
        );
        assert_eq!(watch.share(), Some(1.0));
        assert!(find(vec![root.clone()], 0).groups.is_empty());
        let choice = choose(&found, "a");
        let merged = merge_all(&choice);
        assert_eq!(merged.outcome.skips[0].reason, DIFFERENT.0);
        let never = |_: &Path, _: &Held| panic!("must not be moved");
        assert_eq!(run(&choice, never, unasked).0.skips[0].reason, DIFFERENT.0);
        assert_eq!(files(root), 3);
    }

    #[test]
    fn a_symbolic_link_can_lead_to_another_drive() {
        use std::os::unix::fs::MetadataExt;
        let local = Fixture::new();
        // No test looks for another drive by itself.
        let Some(second) = std::env::var_os("SPACECLARITY_SECOND_DRIVE") else {
            return;
        };
        let second = Path::new(&second);
        let drive = |path: &Path| fs::metadata(path).unwrap().dev();
        assert_ne!(drive(second), drive(&local.0));
        let name = format!(
            "spaceclarity-link-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = second.join(name);
        fs::create_dir(&path).unwrap();
        let remote = Fixture(path);
        let mut choice = pair(&local.0, 200);
        let target = remote.0.join("keeper");
        fs::write(&target, data(1, 200)).unwrap();
        choice.staying = vec![Twin::new(target.clone(), look(&target).unwrap(), false)];
        let going = local.0.join("goes");
        let refused = merge_all(&choice);
        assert_eq!(refused.outcome.skipped, 1);
        assert!(!going.is_symlink());
        choice.symbolic = true;
        let linked = merge_all(&choice);
        assert_eq!(linked.outcome.repacked.unwrap().files, 1);
        assert_eq!(fs::read_link(&going).unwrap(), target);
        assert_eq!(fs::read(&going).unwrap(), data(1, 200));
        assert_eq!(fs::read(&target).unwrap(), data(1, 200));
    }

    #[test]
    fn cancelled_symbolic_staging_discards_the_temporary_link_only() {
        let fixture = Fixture::new();
        let choice = pair(&fixture.0, 100);
        let going = &choice.going[0];
        let (file, now) = hold(going, |_| CHANGED).unwrap();
        let stop = AtomicBool::new(false);
        let kept = keeper(&file, &now, &choice.staying, false, &stop)
            .unwrap()
            .unwrap();
        drop(file);
        stop.store(true, Ordering::Relaxed);
        assert!(put_symbolic(&kept, &going.path, &now, &stop).is_err());
        assert!(!going.path.is_symlink());
        assert_eq!(fs::read(&going.path).unwrap(), data(1, 100));
        assert_eq!(files(&fixture.0), 2);
    }

    #[test]
    fn a_symbolic_link_uses_only_the_reviewed_target() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let mut choice = pair(root, 100);
        choice.symbolic = true;
        let gone = root.join("goes");
        let kept = root.join("stays");
        let merged = merge_all(&choice);
        assert_eq!(merged.outcome.repacked.unwrap().files, 1);
        assert!(gone.is_symlink());
        assert_eq!(fs::read_link(&gone).unwrap(), kept);
        assert_eq!(fs::read(&gone).unwrap(), data(1, 100));
        assert_eq!(files(root), 2);
    }

    #[test]
    fn symbolic_links_never_fall_back_when_the_reviewed_target_changed() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let mut choice = pair(root, 100);
        choice.symbolic = true;
        let other = Fixture::new();
        choice.staying.push(pair(&other.0, 100).staying.remove(0));
        edit(&root.join("stays"), b"changed");
        let result = merge_all(&choice);
        assert_eq!(result.outcome.skipped, 1);
        assert!(!root.join("goes").is_symlink());
        assert_eq!(fs::read(root.join("goes")).unwrap(), data(1, 100));
        assert_eq!(files(root), 2);
    }
}
