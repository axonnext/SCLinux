//! Check cleanup locations on several threads. Nothing here removes a file.
//! A result lists exactly the files that were opened and checked, in the
//! order they were found, so the review is the same on every computer.
use super::*;
use crate::Core::{
    spacemap::{
        DirGuard,
        walk::{self, Begin, Folder, Inside, Opened, Parts, Survey},
    },
    threads::{Lanes, Plan},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::atomic::{AtomicU64, AtomicUsize},
};

/// What a walk may go through.
#[derive(Clone, Copy)]
pub(super) enum Walk<'a> {
    Cleanup(&'a ProtectedDirectories),
    /// Offered as a single folder. A missing entry, a recent change or an
    /// excluded subtree makes the inventory incomplete and rules it out.
    Leftover(&'a ProtectedDirectories, u64),
    /// A folder that somebody chose, which goes to the Trash as one item.
    Whole(&'a ProtectedDirectories),
    Managed,
}

impl Walk<'_> {
    pub(super) fn strict(self) -> bool {
        matches!(self, Self::Leftover(..) | Self::Whole(_))
    }

    pub(super) fn allows(self, stamp: &Stamp) -> bool {
        match self {
            Self::Cleanup(protected) | Self::Leftover(protected, _) | Self::Whole(protected) => {
                !protected.contains(&stamp.id)
            }
            Self::Managed => true,
        }
    }

    fn old_enough(self, stamp: &Stamp, progress: Option<&Progress>) -> bool {
        let Self::Leftover(_, age) = self else {
            return true;
        };
        if stamp.readonly {
            if let Some(p) = progress {
                p.exclude_readonly_leftover();
            }
            return false;
        }
        // A link has the date when it was made, and nothing in it.
        !stamp.ordinary || old_enough(stamp.modified, age)
    }

    /// Open a folder that was listed.
    pub(super) fn folder(
        self,
        folder: &Inside<'_>,
        progress: Option<&Progress>,
    ) -> Option<(Frame, Stamp)> {
        let frame = folder.open().ok()?;
        let stamp = Stamp::new(&platform::files::look(&frame.guard).ok()?);
        (stamp.directory && self.old_enough(&stamp, progress) && self.allows(&stamp))
            .then_some((frame, stamp))
    }

    /// Something else that was listed. A folder that goes as one item can have
    /// anything in it.
    pub(super) fn file<'e>(
        self,
        entry: &'e ScanEntry,
        progress: Option<&Progress>,
    ) -> Option<(&'e Path, Stamp)> {
        let (path, stamp) = Stamp::listed(entry)?;
        let fits = stamp.ordinary || stamp.link || self.strict();
        (fits && self.old_enough(&stamp, progress) && self.allows(&stamp)).then_some((path, stamp))
    }
}

/// What was measured at one location.
pub(super) enum Measured {
    /// Nothing here can be offered, or it could not be read.
    Nothing,
    /// Read, and there is nothing to clean in it.
    Empty,
    /// Another program removes it as a whole. Its files were only counted.
    System {
        bytes: u64,
        files: u64,
    },
    Files(Files),
    Trash(io::Result<(Vec<platform::TrashItem>, (u64, u64))>),
}

pub(super) struct Files {
    root: Stamp,
    entries: Vec<Entry>,
    dirs: Vec<Entry>,
}

/// Held for one location while its files are listed.
pub(super) struct Location {
    index: usize,
    parents: Vec<DirGuard>,
    /// `None` for what another program removes as a whole.
    root: Option<Stamp>,
}

/// Kept from one folder or one batch of files.
#[derive(Default)]
pub(super) struct Found {
    entries: Vec<Entry>,
    dirs: Vec<Entry>,
    bytes: u64,
    files: u64,
    /// Something here keeps the whole location from being offered: a change
    /// in a project's build, or a file among its packages that can't go.
    kept: bool,
}

pub(super) struct Locations<'a> {
    rules: &'a [Rule],
    protected: Option<&'a ProtectedDirectories>,
    cancel: &'a AtomicBool,
    progress: Option<&'a Progress>,
    include_readonly_caches: bool,
    /// Bytes found so far at each location. Several are read at once, and
    /// the window shows one after the other.
    found: Vec<AtomicU64>,
    shown: AtomicUsize,
}

impl<'a> Locations<'a> {
    pub(super) fn new(
        rules: &'a [Rule],
        protected: Option<&'a ProtectedDirectories>,
        cancel: &'a AtomicBool,
        progress: Option<&'a Progress>,
        include_readonly_caches: bool,
    ) -> Self {
        Self {
            rules,
            protected,
            cancel,
            progress,
            include_readonly_caches,
            found: rules.iter().map(|_| AtomicU64::new(0)).collect(),
            shown: AtomicUsize::new(usize::MAX),
        }
    }

    /// Measure the locations. `lead` gets the results in order.
    pub(super) fn read<R>(
        &self,
        background: bool,
        lead: impl FnOnce(&mut dyn FnMut() -> Option<Measured>) -> R,
    ) -> R {
        let mut lanes = Lanes::default();
        let places: Vec<_> = self
            .rules
            .iter()
            .map(|rule| {
                if rule.path.as_os_str().is_empty() {
                    lanes.separate()
                } else {
                    lanes.drive(&rule.path)
                }
            })
            .collect();
        let plan = Plan::new(lanes.media).background(background);
        let run = Run { locations: self };
        walk::walk(&run, plan, &places, self.cancel, lead)
    }

    /// Show what has been found at this location so far.
    pub(super) fn show(&self, index: usize) {
        self.shown.store(index, Ordering::Release);
        self.grow(index, 0);
    }

    fn grow(&self, index: usize, bytes: u64) {
        let total = self.found[index]
            .fetch_add(bytes, Ordering::AcqRel)
            .saturating_add(bytes);
        if let Some(p) = self.progress
            && self.shown.load(Ordering::Acquire) == index
            && total >= self.rules[index].min_bytes
        {
            p.measured(total);
        }
    }

    fn examine(&self) {
        if let Some(p) = self.progress {
            p.examine(1);
        }
    }

    fn mode(&self, location: &Location) -> Walk<'_> {
        let rule = &self.rules[location.index];
        match self.protected {
            Some(protected) if location.root.is_some() => match rule.action {
                Action::Leftover => Walk::Leftover(protected, rule.min_age_days),
                _ => Walk::Cleanup(protected),
            },
            _ => Walk::Managed,
        }
    }

    /// Keep a file if the rule offers it. A file that belongs to an earlier
    /// location is taken out later, when the locations are put in order.
    fn collect(&self, location: &Location, path: &Path, stamp: Stamp, found: &mut Found) {
        let rule = &self.rules[location.index];
        let target = rule.system_target();
        let covered = target.is_none_or(|target| target.accepts(&rule.path, path))
            && catalog::accepts_project_file(rule, path)
            && catalog::accepts_custom(rule, path);
        if covered && eligible_file(&stamp, rule, self.include_readonly_caches) {
            found.bytes = found.bytes.saturating_add(stamp.bytes);
            let path = path.to_owned();
            found.entries.push(Entry { path, stamp });
        } else if rule.group == catalog::PROJECTS {
            // Half a build is no use to a tool that takes it for a whole one.
            found.kept |= catalog::all_or_nothing(rule) || (covered && recent(&stamp, rule));
        }
    }
}

impl Measured {
    /// What the part with the rights of an administrator found.
    fn elsewhere(files: ErrandFiles) -> Self {
        let entries = |pairs: Vec<(PathBuf, Stamp)>| -> Vec<Entry> {
            let entry = |(path, stamp)| Entry { path, stamp };
            pairs.into_iter().map(entry).collect()
        };
        if files.entries.is_empty() {
            return Self::Empty;
        }
        Self::Files(Files {
            root: files.root,
            entries: entries(files.entries),
            dirs: entries(files.dirs),
        })
    }
}

/// Measure one place of the system, for the part without these rights.
pub(crate) fn of_system(rule: &Rule, cancel: &AtomicBool) -> Option<ErrandFiles> {
    let protected = protected_directories().ok()?;
    let rules = std::slice::from_ref(rule);
    let locations = Locations::new(rules, Some(&protected), cancel, None, false);
    let pairs = |entries: Vec<Entry>| {
        let pair = |entry: Entry| (entry.path, entry.stamp);
        entries.into_iter().map(pair).collect()
    };
    match locations.read(false, |next| next())? {
        Measured::Files(files) => Some(ErrandFiles {
            root: files.root,
            entries: pairs(files.entries),
            dirs: pairs(files.dirs),
        }),
        Measured::Empty => Some(ErrandFiles {
            root: look(&rule.path).ok()?,
            entries: Vec::new(),
            dirs: Vec::new(),
        }),
        _ => None,
    }
}

impl Location {
    fn measured(&self, parts: Vec<Found>) -> Measured {
        let Some(root) = &self.root else {
            let (bytes, files) = parts.iter().fold((0u64, 0), |(bytes, files), part| {
                (bytes.saturating_add(part.bytes), files + part.files)
            });
            return if revalidate_directories(&self.parents).is_ok() {
                Measured::System { bytes, files }
            } else {
                Measured::Nothing
            };
        };
        // Not the same as an empty location. The history would take it for one.
        if parts.iter().any(|part| part.kept) {
            return Measured::Nothing;
        }
        let mut entries = Vec::new();
        let mut dirs = Vec::new();
        entries.reserve_exact(parts.iter().map(|part| part.entries.len()).sum());
        for part in parts {
            entries.extend(part.entries);
            dirs.extend(part.dirs);
        }
        if revalidate_directories(&self.parents).is_err() {
            return Measured::Nothing;
        }
        if entries.is_empty() {
            return Measured::Empty;
        }
        Measured::Files(Files {
            root: root.clone(),
            entries,
            dirs,
        })
    }
}

/// The locations that are read together.
struct Run<'a, 'b> {
    locations: &'b Locations<'a>,
}

impl Run<'_, '_> {
    fn removable(&self, index: usize) -> Option<Begin<Self>> {
        let all = self.locations;
        let rule = &all.rules[index];
        let protected = all.protected?;
        if stopped(all.cancel)
            || unsafe_root(&rule.path)
            || (rule.action == Action::System && rule.system_target().is_none())
            || (rule.action == Action::Leftover && !rule.leftover_target())
        {
            return None;
        }
        if rule.action == Action::System && administrator::connected() {
            // It can read places that are closed to this account.
            let found = administrator::measure(rule, all.cancel);
            return Some(Begin::Done(
                found.map_or(Measured::Nothing, Measured::elsewhere),
            ));
        }
        let parents = hold_directories(rule.path.parent()?).ok()?;
        let tree = rule.action.directory();
        let frame = if tree {
            Some(Frame::open(&rule.path).ok()?)
        } else {
            None
        };
        let root = look(&rule.path).ok()?;
        all.examine();
        if rule.action == Action::Leftover && root.readonly {
            if let Some(p) = all.progress {
                p.exclude_readonly_leftover();
            }
            return None;
        }
        if root.directory != tree
            || (rule.action == Action::Leftover && !old_enough(root.modified, rule.min_age_days))
            || protected.contains(&root.id)
        {
            return None;
        }
        // A separate catalogue rule may start inside a protected directory, bypassing
        // the tree walk above it. Check every ancestor too.
        for parent in rule.path.parent()?.ancestors() {
            if protected.contains(&look(parent).ok()?.id) {
                return None;
            }
        }
        let location = Location {
            index,
            parents,
            root: Some(root.clone()),
        };
        let mut found = Found::default();
        Some(match frame {
            Some(root) => Begin::Walk {
                tree: location,
                root,
                place: (),
                found,
            },
            None => {
                all.collect(&location, &rule.path, root, &mut found);
                all.grow(index, found.bytes);
                Begin::Done(location.measured(vec![found]))
            }
        })
    }

    /// What other programs remove is shown as an estimate. Their tools act on
    /// the whole item (e.g. one Steam game), so no removal list is constructed
    /// for them.
    fn managed(&self, index: usize) -> Option<Begin<Self>> {
        let all = self.locations;
        let rule = &all.rules[index];
        if stopped(all.cancel) {
            return None;
        }
        if rule.action == Action::DockerCache {
            // Docker itself has told the size.
            all.examine();
            let bytes = rule.min_bytes;
            return Some(Begin::Done(Measured::System { bytes, files: 1 }));
        }
        let path = &rule.path;
        if !regular_absolute(path) {
            return None;
        }
        let parents = hold_directories(path.parent()?).ok()?;
        let root = look(path).ok()?;
        all.examine();
        if root.ordinary {
            revalidate_directories(&parents).ok()?;
            let bytes = root.bytes;
            return Some(Begin::Done(Measured::System { bytes, files: 1 }));
        }
        if !root.directory {
            return None;
        }
        Some(Begin::Walk {
            root: Frame::open(path).ok()?,
            tree: Location {
                index,
                parents,
                root: None,
            },
            place: (),
            found: Found::default(),
        })
    }
}

impl Survey for Run<'_, '_> {
    type Tree = Location;
    type Place = ();
    type Found = Found;
    type Output = Measured;

    fn begin(&self, tree: usize) -> Begin<Self> {
        let index = tree;
        let all = self.locations;
        let action = all.rules[index].action;
        let begun = if action == Action::Trash {
            Some(Begin::Done(Measured::Trash(platform::trash_items(
                all.cancel,
            ))))
        } else if action.removes_files() {
            self.removable(index)
        } else if action.inspect_only() && all.rules[index].group != catalog::MODELS {
            // A row for information only has no files to review.
            None
        } else {
            self.managed(index)
        };
        begun.unwrap_or(Begin::Done(Measured::Nothing))
    }

    fn open(&self, location: &Location, folder: &Inside<'_>, _: &()) -> Opened<Found> {
        let mode = self.locations.mode(location);
        let action = self.locations.rules[location.index].action;
        match mode.folder(folder, self.locations.progress) {
            Some((frame, stamp)) => {
                let mut found = Found::default();
                // The system keeps its folders, even when they are empty.
                if location.root.is_some() && action != Action::System {
                    found.dirs.push(Entry {
                        path: folder.path.to_owned(),
                        stamp,
                    });
                }
                Opened::Folder(frame, found)
            }
            None if mode.strict() => Opened::Lost(changed()),
            None if catalog::all_or_nothing(&self.locations.rules[location.index]) => {
                Opened::Skip(Some(Found {
                    kept: true,
                    ..Found::default()
                }))
            }
            None => Opened::Skip(None),
        }
    }

    fn list(
        &self,
        location: &Location,
        folder: &mut Folder<'_, Self>,
        _: &(),
        _: &mut Found,
    ) -> io::Result<()> {
        let strict = self.locations.mode(location).strict();
        let rule = &self.locations.rules[location.index];
        loop {
            folder.go_on()?;
            let Some(entry) = folder.next()? else {
                return Ok(());
            };
            self.locations.examine();
            match entry {
                ScanEntry::Skipped if strict => return Err(changed()),
                ScanEntry::Skipped => (),
                ScanEntry::Directory(path, _) if !catalog::enters_folder(rule, &path) => (),
                ScanEntry::Directory(path, number) => folder.enter(path, number, ()),
                file => folder.check(file),
            }
        }
    }

    fn files(&self, location: &Location, files: Vec<ScanEntry>) -> io::Result<Found> {
        let mode = self.locations.mode(location);
        let together = catalog::all_or_nothing(&self.locations.rules[location.index]);
        let mut found = Found::default();
        for file in files {
            if stopped(self.locations.cancel) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Some((path, stamp)) = mode.file(&file, self.locations.progress) else {
                if mode.strict() {
                    return Err(changed());
                }
                // Such as the socket of a program that runs.
                found.kept |= together;
                continue;
            };
            if location.root.is_some() {
                self.locations.collect(location, path, stamp, &mut found);
            } else {
                found.bytes = found.bytes.saturating_add(stamp.bytes);
                found.files += 1;
            }
        }
        self.locations.grow(location.index, found.bytes);
        Ok(found)
    }

    fn finish(&self, _: usize, location: &Location, found: io::Result<Parts<Found>>) -> Measured {
        // A path or identity change invalidates the entire location. No
        // measurements from a redirected subtree enter a live review.
        let Ok(found) = found else {
            return Measured::Nothing;
        };
        let mut parts = Vec::new();
        found.all(|part| parts.push(part));
        location.measured(parts)
    }
}

/// Files that a row of the review has already, by what they are and where.
pub(super) type Known = HashSet<(Identity, u64)>;

fn known_as(entry: &Entry) -> (Identity, u64) {
    let mut path = DefaultHasher::new();
    entry.path.hash(&mut path);
    (entry.stamp.id.clone(), path.finish())
}

/// Count each file once. One that keeps another name somewhere else takes up
/// its space until that is gone too, so removing it here frees nothing.
fn count_names(entries: &mut [Entry]) {
    let mut names: HashMap<Identity, u32> = HashMap::new();
    let several = |entry: &&mut Entry| entry.stamp.names > 1 && !entry.stamp.link;
    for entry in entries.iter_mut().filter(several) {
        *names.entry(entry.stamp.id.clone()).or_default() += 1;
    }
    for entry in entries.iter_mut().filter(several) {
        let here = names.insert(entry.stamp.id.clone(), 0).unwrap_or(0);
        if here < entry.stamp.names {
            entry.stamp.bytes = 0;
        }
    }
}

/// The space that is free once all of these are gone.
pub(super) fn freed(entries: &[Entry]) -> u64 {
    let mut names: HashMap<&Identity, u32> = HashMap::new();
    let mut bytes = 0u64;
    for entry in entries {
        let here = match entry.stamp.names {
            1 => 1,
            _ => {
                let here = names.entry(&entry.stamp.id).or_default();
                *here += 1;
                *here
            }
        };
        if here == entry.stamp.names {
            bytes = bytes.saturating_add(entry.stamp.bytes);
        }
    }
    bytes
}

/// Turn a measurement into a row for review. Every file belongs to the first
/// location that lists it, so the caller goes through them in order.
pub(super) fn finding(
    rule: Rule,
    measured: Measured,
    known: &mut Known,
    protected: Option<&ProtectedDirectories>,
    cancelled: bool,
) -> Option<Finding> {
    let files = match measured {
        Measured::Nothing | Measured::Empty => return None,
        Measured::Trash(listing) => return trash_row(rule, listing, cancelled),
        Measured::System { bytes, files } => {
            return (bytes != 0 && bytes >= rule.min_bytes).then(|| Finding {
                rule,
                bytes,
                files,
                review: Arc::new(Review::System),
            });
        }
        Measured::Files(files) => files,
    };
    let count = files.entries.len();
    let mut entries = files.entries;
    entries.retain(|entry| !known.contains(&known_as(entry)));
    let overlap = entries.len() != count;
    count_names(&mut entries);
    let sizes = entries.iter().map(|entry| entry.stamp.bytes);
    let bytes = sizes.fold(0, u64::saturating_add);
    let readonly_files = entries.iter().filter(|entry| entry.stamp.readonly).count() as u64;
    if entries.is_empty() || bytes < rule.min_bytes || (rule.action == Action::Leftover && overlap)
    {
        return None;
    }
    entries.sort_by_key(|entry| !catalog::goes_first(&rule, &entry.path));
    known.extend(entries.iter().map(known_as));
    let mut dirs = files.dirs;
    // Children must be empty and removed before their parents.
    dirs.reverse();
    let reviewed = Box::new(rule.clone());
    Some(Finding {
        rule,
        bytes,
        files: entries.len() as u64,
        review: Arc::new(Review::Files {
            reviewed,
            protected: protected?.clone(),
            root: files.root,
            readonly_files,
            entries,
            dirs,
        }),
    })
}

/// Measure one location by itself.
#[cfg(test)]
pub(super) fn inventory_outside_protected_directories(
    rule: Rule,
    cancel: &AtomicBool,
    known: &mut Known,
    progress: Option<&Progress>,
    include_readonly_caches: bool,
    protected: &ProtectedDirectories,
) -> Option<Finding> {
    let rules = [rule];
    let locations = Locations::new(
        &rules,
        Some(protected),
        cancel,
        progress,
        include_readonly_caches,
    );
    let measured = locations.read(false, |next| next())?;
    let [rule] = rules;
    finding(rule, measured, known, Some(protected), stopped(cancel))
}

#[cfg(test)]
pub(super) fn managed_size(
    path: &Path,
    cancel: &AtomicBool,
    progress: Option<&Progress>,
) -> Option<(u64, u64)> {
    let rules = [Rule {
        id: "managed".into(),
        label: "Managed".into(),
        detail: String::new(),
        running: false,
        path: path.to_owned(),
        action: Action::Steam(1),
        group: "Steam games".into(),
        default_selected: false,
        min_age_days: 0,
        min_bytes: 0,
        reach: Default::default(),
    }];
    let locations = Locations::new(&rules, None, cancel, progress, false);
    match locations.read(false, |next| next())? {
        Measured::System { bytes, files } => Some((bytes, files)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use crate::Core::threads::with_threads;

    fn rule(path: PathBuf, action: Action) -> Rule {
        Rule {
            id: path.display().to_string(),
            label: "Fixture".into(),
            detail: String::new(),
            running: false,
            path,
            action,
            group: "Temporary".into(),
            default_selected: true,
            min_age_days: 0,
            min_bytes: 0,
            reach: Default::default(),
        }
    }

    /// Everything about the rows that a review or a removal depends on.
    fn rows(rules: &[Rule], protected: &ProtectedDirectories, progress: &Progress) -> Vec<String> {
        let stop = AtomicBool::new(false);
        let locations = Locations::new(rules, Some(protected), &stop, Some(progress), false);
        let mut known = HashSet::new();
        progress.prepare(rules.iter().map(|rule| (rule.group.as_str(), 1)));
        locations.read(false, |next| {
            rules
                .iter()
                .enumerate()
                .map(|(index, rule)| {
                    progress.start(&rule.group, &rule.label);
                    locations.show(index);
                    let measured = next().unwrap();
                    // The last batch is counted before the result is ready.
                    let seen = progress.snapshot().bytes;
                    let row = finding(rule.clone(), measured, &mut known, Some(protected), false);
                    let bytes = row.as_ref().map_or(0, |row| row.bytes);
                    progress.settled(bytes);
                    assert_eq!(progress.snapshot().bytes, bytes);
                    progress.finish_location(index as u64 + 1, 0);
                    format!("{seen} {row:?}")
                })
                .collect()
        })
    }

    #[test]
    fn an_empty_place_is_told_from_one_that_cannot_be_read() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        for folder in ["cleared/left behind", "filled", "own"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(root.join("filled/file"), b"12345").unwrap();
        let protected = ProtectedDirectories {
            installation: directory_identity(&root.join("own")).unwrap(),
            data: directory_identity(&root.join("own")).unwrap(),
        };
        let rules: Vec<_> = ["cleared", "filled", "own", "missing"]
            .map(|name| rule(root.join(name), Action::Cache))
            .into();
        let stop = AtomicBool::new(false);
        let locations = Locations::new(&rules, Some(&protected), &stop, None, false);
        locations.read(false, |next| {
            assert!(matches!(next().unwrap(), Measured::Empty));
            assert!(matches!(next().unwrap(), Measured::Files(_)));
            assert!(matches!(next().unwrap(), Measured::Nothing));
            assert!(matches!(next().unwrap(), Measured::Nothing));
        });
    }

    #[test]
    fn a_place_that_is_gone_is_known_by_its_name() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("file"), b"12345").unwrap();
        let places = ["folder", "file", "missing", "missing/folder/file"].map(|p| root.join(p));
        let asked = [places.to_vec(), vec!["relative".into()]].concat();
        assert_eq!(gone(asked), places[2..]);
        // Nobody follows a link to find out.
        std::os::unix::fs::symlink(root.join("folder"), root.join("link")).unwrap();
        assert!(gone(vec![root.join("link/missing")]).is_empty());
    }

    #[test]
    fn locations_read_together_come_out_as_if_read_one_by_one() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        for folder in 0..40 {
            let inside = root.join(format!("all/{}/{folder}", folder % 7));
            fs::create_dir_all(&inside).unwrap();
            for file in 0..folder * 3 {
                fs::write(inside.join(format!("{file}")), vec![1; file + 1]).unwrap();
            }
        }
        fs::write(root.join("single"), b"12345").unwrap();
        let own = Fixture::new();
        let protected = ProtectedDirectories {
            installation: directory_identity(&own.0).unwrap(),
            data: directory_identity(&root.join("all/3")).unwrap(),
        };
        let mut rules = vec![
            rule(root.join("all/1"), Action::Cache),
            rule(root.join("missing"), Action::Cache),
            // It holds the first location, so those files aren't counted again.
            rule(root.join("all"), Action::Tree),
            rule(root.join("single"), Action::Installer),
            rule(root.join("all/2"), Action::Cache),
            rule(root.join("all"), Action::Steam(1)),
            rule(root.join("all/3"), Action::Tree),
        ];
        rules[4].min_bytes = 1 << 30;
        let progress = Progress::default();
        let one = with_threads(1, || rows(&rules, &protected, &progress));
        let examined = progress.snapshot().inspected;
        assert!(one[1].ends_with("None") && one[6].ends_with("None"));
        // Everything in it already belongs to an earlier location.
        assert!(one[4].ends_with("None"));
        for threads in [2, 7, 16] {
            let progress = Progress::default();
            assert_eq!(
                with_threads(threads, || rows(&rules, &protected, &progress)),
                one
            );
            assert_eq!(progress.snapshot().inspected, examined);
        }
        let stop = AtomicBool::new(false);
        let mut known = HashSet::new();
        let scan = |index: usize, known: &mut Known| {
            let rule = rules[index].clone();
            inventory_outside_protected_directories(rule, &stop, known, None, false, &protected)
        };
        let first = scan(0, &mut known).unwrap();
        let second = scan(2, &mut known).unwrap();
        let alone = scan(2, &mut HashSet::new()).unwrap();
        assert_eq!(first.files + second.files, alone.files);
        assert_eq!(first.bytes + second.bytes, alone.bytes);
        // The protected folder is left out of the review, not of the estimate.
        let (_, all) = managed_size(&root.join("all"), &stop, None).unwrap();
        assert_eq!(all, (0..40).map(|folder| folder * 3).sum::<u64>());
        assert!(alone.files < all);
    }
}
