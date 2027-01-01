//! The package manager, Flatpak, Snap or Steam takes an app off. Only folders
//! of this account that have the app's name are reviewed here afterwards.
//! These capabilities never come from imported files or the presentation.
use super::*;
use crate::Core::{
    apps::{self, Kept, Removal},
    catalog::Left,
    footprint::Uninstall,
};
use std::{sync::Mutex, thread};

const CHECK_FAILED: &str = "Removal could not be verified. No files were moved.";
const STILL_INSTALLED: &str = "The app is still installed. No files were moved.";
const WORKING: &str = "Uninstalling. This can take a few minutes.";
/// What the window says while another one waits for an answer.
pub(crate) const OPENED: &str = "Finish uninstalling in the window that opened. SpaceClarity goes on by itself when the app is gone.";
const NONE: &str = "No eligible leftovers were found.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Start = 1,
    Check,
    Pick,
    Confirm,
    Done,
}

/// How far an app is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Waiting,
    /// Its turn has come.
    Open,
    Gone,
    Kept,
}

impl State {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting",
            Self::Open => "Uninstalling",
            Self::Gone => "Uninstalled",
            Self::Kept => "Still installed",
        }
    }
}

/// An app that was chosen on the Apps page.
#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) app: String,
    pub(crate) state: State,
    removal: Uninstall,
    kept: Option<Kept>,
}

impl Target {
    pub(crate) fn new(app: String, removal: Uninstall) -> Self {
        Self {
            app,
            state: State::Waiting,
            removal,
            kept: None,
        }
    }

    fn gone(&self) -> bool {
        apps::gone(&self.removal.how)
    }
}

/// What the window asks for and shows while apps are uninstalled.
#[derive(Default)]
pub(crate) struct Watch {
    pub(crate) stop: AtomicBool,
    /// Go on without waiting for the app whose turn it is.
    pub(crate) skip: AtomicBool,
    shown: Mutex<Option<(Vec<State>, &'static str)>>,
}

impl Watch {
    fn show(&self, targets: &[Target], notice: &'static str) {
        let states = targets.iter().map(|target| target.state).collect();
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = Some((states, notice));
    }

    /// How far each app is, if that changed since the last time.
    pub(crate) fn news(&self) -> Option<(Vec<State>, &'static str)> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

pub(crate) struct Session {
    pub(crate) targets: Vec<Target>,
    pub(crate) stage: Stage,
    pub(crate) notice: &'static str,
    pub(crate) rows: Vec<Bucket>,
    pub(crate) moved: u64,
    pub(crate) skipped: u64,
    demo: bool,
}

pub(crate) struct Bucket {
    /// Which of the apps left it.
    pub(crate) app: usize,
    pub(crate) label: &'static str,
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) selected: bool,
    entries: Vec<Entry>,
    /// The app's folder that this is in.
    root: Option<(PathBuf, Identity)>,
    /// A folder that can go as one item, and the folders in it.
    whole: Option<(Stamp, Vec<Entry>)>,
}

impl Session {
    pub(crate) fn new(targets: Vec<Target>, demo: bool) -> Self {
        let notice = if targets.len() == 1 {
            "The app’s package manager uninstalls it. Remaining caches, logs and settings are shown here afterwards."
        } else {
            "Each app’s package manager uninstalls it, one app after the other. Remaining caches, logs and settings are shown here afterwards."
        };
        Self {
            targets,
            demo,
            stage: Stage::Start,
            notice,
            rows: Vec::new(),
            moved: 0,
            skipped: 0,
        }
    }

    /// Whether an app was taken off, so that the list isn't right any more.
    pub(crate) fn changed(&self) -> bool {
        !self.demo && self.targets.iter().any(|app| app.state == State::Gone)
    }

    /// Why an app is still there, if it isn't said already.
    pub(crate) fn reason(&self) -> Option<&'static str> {
        let reason = self.targets.iter().find_map(|app| app.kept)?.reason();
        (reason != self.notice).then_some(reason)
    }

    pub(crate) fn toggle(&mut self, index: usize) {
        if self.stage == Stage::Pick
            && let Some(row) = self.rows.get_mut(index)
        {
            row.selected = !row.selected;
        }
    }

    pub(crate) fn next(&mut self, watch: &Watch) {
        if stopped(&watch.stop) {
            return;
        }
        if self.stage == Stage::Pick {
            if self.rows.iter().any(|r| r.selected) {
                self.stage = Stage::Confirm;
                self.notice = "Move the selected leftovers to the Trash? Removing settings resets your preferences for the app.";
            }
            return;
        }
        if self.demo {
            self.simulate();
            return;
        }
        let result = match self.stage {
            Stage::Start => self.uninstall(watch),
            Stage::Check => self.check(watch),
            Stage::Confirm => self.trash(&watch.stop),
            _ => Ok(()),
        };
        if let Err(message) = result {
            self.notice = message;
            if self.stage == Stage::Confirm {
                self.rows.clear();
                self.stage = Stage::Check;
            }
        }
    }

    fn simulate(&mut self) {
        match self.stage {
            Stage::Start => {
                for (app, target) in self.targets.iter_mut().enumerate() {
                    target.state = State::Gone;
                    let name = target.app.to_lowercase().replace(' ', "-");
                    let left = [
                        ("Caches", format!("/home/demo/.cache/{name}"), 645 << 20),
                        ("Logs", format!("/home/demo/.config/{name}/logs"), 12 << 20),
                        (
                            "Settings",
                            format!("/home/demo/.config/{name}/settings.conf"),
                            24 << 10,
                        ),
                    ];
                    self.rows.extend(left.map(|(label, path, bytes)| Bucket {
                        app,
                        label,
                        path: path.into(),
                        bytes,
                        selected: false,
                        entries: vec![],
                        root: None,
                        whole: None,
                    }));
                }
                self.review();
            }
            Stage::Confirm => {
                self.rows.clear();
                self.stage = Stage::Done;
                self.notice = "This demo leaves your files untouched.";
            }
            _ => {}
        }
    }

    pub(crate) fn back(&mut self) {
        if self.stage == Stage::Confirm {
            self.review();
        }
    }

    fn review(&mut self) {
        if self.rows.is_empty() {
            self.stage = Stage::Done;
            self.notice = NONE;
        } else {
            self.stage = Stage::Pick;
            self.notice = "Select only the remaining files you no longer need. Saved games and personal folders are excluded.";
        }
    }

    /// Give every app its turn, until the person stops.
    fn turns(
        &mut self,
        watch: &Watch,
        mut gone: impl FnMut(&Target) -> bool,
        mut take_off: impl FnMut(&Target) -> Result<(), Kept>,
        mut pause: impl FnMut(),
    ) {
        for index in 0..self.targets.len() {
            if stopped(&watch.stop) {
                return;
            }
            // One app can take another one along.
            if gone(&self.targets[index]) {
                self.targets[index].state = State::Gone;
                continue;
            }
            let steam = matches!(self.targets[index].removal.how, Removal::Game(..));
            self.targets[index].state = State::Open;
            watch.show(&self.targets, if steam { OPENED } else { WORKING });
            watch.skip.store(false, Ordering::Relaxed);
            let target = &self.targets[index];
            let result = take_off(target);
            let mut is_gone = gone(target);
            // Steam has a window of its own. Nobody knows how long it is open.
            while steam && result.is_ok() && !is_gone {
                if stopped(&watch.stop) || watch.skip.swap(false, Ordering::Relaxed) {
                    break;
                }
                pause();
                is_gone = gone(target);
            }
            let target = &mut self.targets[index];
            target.kept = result.err().filter(|_| !is_gone);
            target.state = if is_gone { State::Gone } else { State::Kept };
        }
    }

    fn uninstall(&mut self, watch: &Watch) -> Result<(), &'static str> {
        let take_off = |target: &Target| apps::uninstall(&target.removal.how);
        let pause = || thread::sleep(Duration::from_millis(200));
        self.turns(watch, Target::gone, take_off, pause);
        self.stage = Stage::Check;
        if stopped(&watch.stop) {
            for target in &mut self.targets {
                if target.state != State::Gone {
                    target.state = State::Kept;
                }
            }
            self.notice =
                "Stopped. You can check for leftovers of the apps that are uninstalled already.";
            return Ok(());
        }
        self.check(watch)
    }

    /// Look for what the apps left behind.
    fn check(&mut self, watch: &Watch) -> Result<(), &'static str> {
        self.rows.clear();
        for target in &mut self.targets {
            target.state = if target.gone() {
                State::Gone
            } else {
                State::Kept
            };
        }
        watch.show(&self.targets, "Looking for leftovers…");
        if !self.targets.iter().any(|app| app.state == State::Gone) {
            let reason = self.targets.iter().find_map(|app| app.kept);
            return Err(reason.map_or(STILL_INSTALLED, Kept::reason));
        }
        let protected = protected_directories().map_err(|_| CHECK_FAILED)?;
        let mut rows = vec![];
        for (left, id) in self.after(&watch.stop).ok_or(CHECK_FAILED)? {
            let found = buckets(&left, &id, &protected, &watch.stop);
            rows.extend(found.map_err(|_| CHECK_FAILED)?);
        }
        self.rows = rows;
        self.review();
        Ok(())
    }

    /// The folders of the apps that are gone, each of them once.
    fn after(&self, stop: &AtomicBool) -> Option<Vec<(Left, Identity)>> {
        let gone = self.targets.iter().enumerate();
        let gone = gone.filter(|(_, app)| app.state == State::Gone);
        let names: Vec<_> = gone
            .map(|(index, app)| (index, app.removal.names.as_slice()))
            .collect();
        let found = catalog::uninstalled_folders(&names, stop)?;
        let with_id = found
            .into_iter()
            .filter_map(|left| directory_identity(&left.path).ok().map(|id| (left, id)));
        Some(with_id.collect())
    }

    fn trash(&mut self, stop: &AtomicBool) -> Result<(), &'static str> {
        // An app can have been installed again in the meantime.
        for target in &mut self.targets {
            if target.state == State::Gone && !target.gone() {
                target.state = State::Kept;
                return Err(STILL_INSTALLED);
            }
        }
        let roots = self.after(stop).ok_or(CHECK_FAILED)?;
        let protected = protected_directories().map_err(|_| CHECK_FAILED)?;
        for row in self.rows.iter().filter(|r| r.selected) {
            let root = row.root.as_ref();
            let root = root.filter(|(path, id)| {
                let mut same = roots.iter().map(|(left, now)| (&left.path, now));
                same.any(|now| now == (path, id))
            });
            if protected.contains(&root.ok_or(CHECK_FAILED)?.1) {
                return Err(CHECK_FAILED);
            }
        }
        for row in self.rows.iter().filter(|r| r.selected) {
            let count = row.entries.len() as u64;
            let put = |path: &Path, held: &fs_guard::Held, check: &dyn Fn() -> bool| {
                platform::trash::put(path, held, check)
            };
            if !stopped(stop) && trash_whole(row, &protected, stop, put).is_ok() {
                self.moved += count;
                continue;
            }
            for entry in &row.entries {
                if stopped(stop) || trash_one(row, entry, &protected, trashing::move_file).is_err()
                {
                    self.skipped += 1;
                } else {
                    self.moved += 1;
                }
            }
        }
        self.stage = Stage::Done;
        self.notice = "Only verified files were moved to the Trash. Review any skipped files before trying again.";
        self.rows.clear();
        Ok(())
    }
}

/// What something at the top of an app's folder is, by its name.
fn bucket_for(path: &Path, app: &str) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_lowercase();
    match name.as_str() {
        "cache"
        | "caches"
        | "cache_data"
        | "code cache"
        | "gpucache"
        | "shadercache"
        | "shader cache"
        | "dawncache"
        | "dawngraphitecache"
        | "dawnwebgpucache"
        | "grshadercache"
        | "graphitedawncache"
        | "webcache"
        | "htmlcache"
        | "localcache"
        | "cacheddata"
        | "cachedextensionvsixs" => return Some("Caches"),
        "log" | "logs" | "crash reports" | "crashdumps" | "crashes" | "crashpad" => {
            return Some("Logs");
        }
        "config" | "preferences" | "settings" => return Some("Settings"),
        _ => (),
    }
    // Such as `vlcrc` and `htoprc`.
    if name.strip_suffix("rc") == Some(app.to_lowercase().as_str()) {
        return Some("Settings");
    }
    let (stem, kind) = name.rsplit_once('.')?;
    let settings = match kind {
        "ini" | "cfg" | "conf" | "config" => true,
        "axn2" | "json" | "toml" | "xml" | "yaml" | "yml" => {
            stem == app.to_lowercase()
                || ["config", "option", "preference", "prefs", "setting"]
                    .iter()
                    .any(|word| stem.contains(word))
        }
        _ => false,
    };
    settings.then_some("Settings")
}

fn allowed(label: &str, relative: &Path) -> bool {
    let Some(name) = relative.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if relative.iter().any(|part| {
        part.to_str().is_none_or(|s| {
            let s = s.to_ascii_lowercase();
            s.starts_with('.')
                || [
                    "cookie",
                    "history",
                    "profile",
                    "bookmarks",
                    "session",
                    "password",
                    "login",
                    "token",
                    "account",
                    "savegame",
                    "credential",
                    "backup",
                ]
                .iter()
                .any(|sensitive| s.contains(sensitive))
        })
    }) {
        return false;
    }
    let name = name.to_ascii_lowercase();
    let kind = name.rsplit_once('.').map_or("", |(_, kind)| kind);
    match label {
        "Settings" => relative.iter().count() == 1,
        "Logs" => name.contains(".log") || matches!(kind, "dmp" | "mdmp" | "etl" | "txt"),
        // Anything but a document that someone put there.
        "Caches" => !matches!(
            kind,
            "doc"
                | "docx"
                | "odp"
                | "ods"
                | "odt"
                | "pdf"
                | "ppt"
                | "pptx"
                | "rtf"
                | "xls"
                | "xlsx"
        ),
        _ => false,
    }
}

/// The app's caches, logs and settings, with every file that can go.
fn buckets(
    left: &Left,
    id: &Identity,
    protected: &ProtectedDirectories,
    stop: &AtomicBool,
) -> io::Result<Vec<Bucket>> {
    let path = &left.path;
    let held = hold_directories(path)?;
    if directory_identity(path)? != *id || protected.contains(id) {
        return Err(changed());
    }
    let app = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(changed)?;
    let bucket = |label, place: PathBuf, entries: Vec<Entry>, whole| Bucket {
        app: left.app,
        label,
        bytes: measure::freed(&entries),
        path: place,
        selected: false,
        entries,
        root: Some((path.to_owned(), id.clone())),
        whole,
    };
    let mut rows = vec![];
    let mut folders = vec![];
    if left.cache {
        folders.push(("Caches", path.to_owned()));
    } else {
        let items = fs::read_dir(path)?.flatten();
        let mut items: Vec<_> = items.map(|item| item.path()).collect();
        items.sort();
        for item in items {
            let Some(label) = bucket_for(&item, app) else {
                continue;
            };
            let Ok(stamp) = look(&item) else {
                continue;
            };
            if stamp.directory && label != "Settings" {
                folders.push((label, item));
            } else if stamp.ordinary
                && label == "Settings"
                && !stamp.readonly
                && allowed(label, Path::new(item.file_name().ok_or_else(changed)?))
            {
                let entries = vec![Entry {
                    path: item.clone(),
                    stamp,
                }];
                rows.push(bucket(label, item, entries, None));
            }
        }
    }
    let rules: Vec<_> = folders
        .iter()
        .map(|(label, folder)| Rule {
            id: String::new(),
            label: (*label).into(),
            detail: String::new(),
            running: false,
            path: folder.clone(),
            action: Action::Tree,
            group: "Applications".into(),
            default_selected: false,
            min_age_days: 0,
            min_bytes: 0,
            reach: Default::default(),
        })
        .collect();
    let locations = measure::Locations::new(&rules, Some(protected), stop, None, false);
    let measured: Vec<_> = locations.read(false, |next| {
        std::iter::from_fn(next).take(rules.len()).collect()
    });
    if stopped(stop) || measured.len() != rules.len() {
        return Err(changed());
    }
    let mut known = HashSet::new();
    for ((rule, measured), (label, folder)) in rules.into_iter().zip(measured).zip(folders) {
        let found = measure::finding(rule, measured, &mut known, Some(protected), false);
        let review = found.and_then(|found| Arc::into_inner(found.review));
        let Some(Review::Files {
            entries,
            root,
            dirs,
            ..
        }) = review
        else {
            continue;
        };
        let count = entries.len();
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|entry| {
                let relative = entry.path.strip_prefix(path);
                relative.is_ok_and(|relative| allowed(label, relative))
            })
            .collect();
        if !entries.is_empty() {
            let whole = (entries.len() == count).then_some((root, dirs));
            rows.push(bucket(label, folder, entries, whole));
        }
    }
    revalidate_directories(&held)?;
    rows.sort_by(|a, b| a.label.cmp(b.label).then_with(|| a.path.cmp(&b.path)));
    Ok(rows)
}

/// Whether a row still is what it was when it was shown, as far as the folders
/// around it go.
fn in_place(row: &Bucket, protected: &ProtectedDirectories) -> io::Result<()> {
    let (root, id) = row.root.as_ref().ok_or_else(changed)?;
    let app = root.file_name().and_then(|name| name.to_str());
    let fits = match row.path == *root {
        // A folder among the caches is one as a whole.
        true => row.label == "Caches",
        false => {
            row.path.parent() == Some(root)
                && app.and_then(|app| bucket_for(&row.path, app)) == Some(row.label)
        }
    };
    if !fits || directory_identity(root)? != *id || protected.contains(id) {
        return Err(changed());
    }
    Ok(())
}

/// Move a folder that only has files in it which can go.
fn trash_whole(
    row: &Bucket,
    protected: &ProtectedDirectories,
    stop: &AtomicBool,
    transfer: impl FnOnce(&Path, &fs_guard::Held, &dyn Fn() -> bool) -> io::Result<()>,
) -> io::Result<()> {
    let (root, folders) = row.whole.as_ref().ok_or_else(changed)?;
    in_place(row, protected)?;
    let contents = trashing::Contents {
        path: &row.path,
        root,
        files: &row.entries,
        folders,
        mode: Walk::Whole(protected),
    };
    let held = take(&row.path)?;
    if held.stamp() != root || !contents.unchanged(stop) {
        return Err(changed());
    }
    transfer(&row.path, &held, &|| contents.unchanged(stop))
}

fn trash_one(
    row: &Bucket,
    entry: &Entry,
    protected: &ProtectedDirectories,
    transfer: impl FnOnce(&Path, &fs_guard::Held) -> io::Result<()>,
) -> io::Result<()> {
    in_place(row, protected)?;
    let (root, _) = row.root.as_ref().ok_or_else(changed)?;
    let relative = entry.path.strip_prefix(root).map_err(|_| changed())?;
    if !allowed(row.label, relative)
        || !entry.path.starts_with(&row.path)
        || entry.stamp.directory
        || entry.stamp.readonly
    {
        return Err(changed());
    }
    let parent = entry.path.parent().ok_or_else(changed)?;
    let _held = hold_directories(parent)?;
    for ancestor in parent
        .ancestors()
        .take_while(|ancestor| ancestor.starts_with(root))
    {
        if protected.contains(&directory_identity(ancestor)?) {
            return Err(changed());
        }
    }
    let held = take(&entry.path)?;
    if *held.stamp() != entry.stamp {
        return Err(changed());
    }
    transfer(&entry.path, &held)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    fn file(path: &Path) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"demo").unwrap();
        path.to_owned()
    }

    fn targets(names: &[&str]) -> Vec<Target> {
        let target = |&name: &&str| {
            let how = match name {
                "E" => Removal::Game(7, "/nowhere/appmanifest_7.acf".into()),
                _ => Removal::Package(name.to_lowercase()),
            };
            let names = vec![name.to_owned()];
            Target::new(name.into(), Uninstall { how, names })
        };
        names.iter().map(target).collect()
    }

    #[test]
    fn demo_uninstall_requires_manual_review_and_separate_confirmation() {
        let watch = Watch::default();
        let mut session = Session::new(targets(&["Studio Canvas", "Notes"]), true);
        assert!(session.stage == Stage::Start);
        session.next(&watch);
        assert!(session.stage == Stage::Pick);
        let owners: Vec<_> = session.rows.iter().map(|row| row.app).collect();
        assert_eq!(owners, [0, 0, 0, 1, 1, 1]);
        assert!(session.rows.iter().all(|r| !r.selected));
        session.next(&watch);
        assert!(session.stage == Stage::Pick);
        session.toggle(usize::MAX);
        session.toggle(0);
        session.next(&watch);
        assert!(session.stage == Stage::Confirm);
        session.toggle(1);
        assert!(!session.rows[1].selected);
        session.back();
        assert!(session.stage == Stage::Pick);
        session.next(&watch);
        session.next(&watch);
        assert!(session.stage == Stage::Done);
        assert_eq!(session.moved, 0);
        assert!(!session.changed());
    }

    #[test]
    fn apps_are_uninstalled_one_after_the_other() {
        use std::cell::{Cell, RefCell};
        let watch = Watch::default();
        let mut session = Session::new(targets(&["A", "B", "C", "D", "E"]), false);
        // B goes along with A. Something else needs C, and nobody enters the
        // password for D. Steam takes a while for E.
        let gone = RefCell::new(HashSet::new());
        let asked = RefCell::new(Vec::new());
        let waited = Cell::new(0);
        session.turns(
            &watch,
            |target| gone.borrow().contains(&target.app),
            |target| {
                asked.borrow_mut().push(target.app.clone());
                match target.app.as_str() {
                    "A" => gone.borrow_mut().extend(["A".to_owned(), "B".to_owned()]),
                    "C" => return Err(Kept::Needed),
                    "D" => return Err(Kept::Password),
                    _ => {
                        // What the window shows during the last one's turn.
                        let (states, notice) = watch.news().unwrap();
                        let (gone, kept) = (State::Gone, State::Kept);
                        assert_eq!(states, [gone, gone, kept, kept, State::Open]);
                        assert_eq!(notice, OPENED);
                    }
                }
                Ok(())
            },
            || {
                waited.set(waited.get() + 1);
                if waited.get() == 3 {
                    gone.borrow_mut().insert("E".to_owned());
                }
            },
        );
        assert_eq!(*asked.borrow(), ["A", "C", "D", "E"]);
        let states: Vec<_> = session.targets.iter().map(|target| target.state).collect();
        let (gone, kept) = (State::Gone, State::Kept);
        assert_eq!(states, [gone, gone, kept, kept, gone]);
        assert!(session.changed() && waited.get() == 3);
        assert_eq!(session.reason(), Some(Kept::Needed.reason()));
        // A game that stays can be skipped.
        let mut session = Session::new(targets(&["E"]), false);
        let skip = || watch.skip.store(true, Ordering::Relaxed);
        session.turns(&watch, |_| false, |_| Ok(()), skip);
        assert!(session.targets[0].state == State::Kept && session.reason().is_none());
        // Once stopped, nothing else is taken off.
        watch.stop.store(true, Ordering::Relaxed);
        let mut session = Session::new(targets(&["A"]), false);
        session.turns(&watch, |_| false, |_| panic!("stopped"), || ());
        assert!(session.targets[0].state == State::Waiting && !session.changed());
    }

    fn protected(fixture: &Fixture) -> ProtectedDirectories {
        let own = fixture.0.join("SpaceClarity");
        fs::create_dir_all(&own).unwrap();
        ProtectedDirectories {
            installation: directory_identity(&own).unwrap(),
            data: directory_identity(&own).unwrap(),
        }
    }

    #[test]
    fn leftover_review_excludes_private_data_and_rechecks_every_file() {
        let fixture = Fixture::new();
        let root = fixture.0.join("Studio Canvas");
        for name in [
            "settings.ini",
            "Studio Canvas.xml",
            "studio canvasrc",
            "app-config.json",
            "Drawings.json",
            "Session.ini",
            "Notes.txt",
            "Cache/sub/file.cache",
            "Cache/f_00001a",
            "Code Cache/js/0123456789abcdef_0",
            "logs/App.log",
            "logs/2026-12-01 10:15.txt",
            "Cache/History.bin",
            "Cache/Cookies.tmp",
            "Cache/Account/Cache.bin",
            "Cache/User.docx",
            "logs/Session.log",
            "logs/Bookmarks.log",
            "Saves/file.bin",
            "Passwords.cfg",
            "SavedGames/SaveGame.log",
        ] {
            file(&root.join(name));
        }
        let protected = protected(&fixture);
        let stop = AtomicBool::new(false);
        let id = directory_identity(&root).unwrap();
        let left = Left {
            app: 3,
            path: root.clone(),
            cache: false,
        };
        let rows = buckets(&left, &id, &protected, &stop).unwrap();
        let mut found = Vec::new();
        for row in &rows {
            assert!(!row.selected && row.app == 3);
            assert_eq!(row.bytes, 4096 * row.entries.len() as u64);
            for entry in &row.entries {
                let name = entry.path.strip_prefix(&root).unwrap();
                found.push((row.label, name.to_str().unwrap().to_owned()));
            }
        }
        found.sort();
        let expected = [
            ("Caches", "Cache/f_00001a"),
            ("Caches", "Cache/sub/file.cache"),
            ("Caches", "Code Cache/js/0123456789abcdef_0"),
            ("Logs", "logs/2026-12-01 10:15.txt"),
            ("Logs", "logs/App.log"),
            ("Settings", "Studio Canvas.xml"),
            ("Settings", "app-config.json"),
            ("Settings", "settings.ini"),
            ("Settings", "studio canvasrc"),
        ];
        assert_eq!(
            found,
            expected.map(|(label, name)| (label, name.to_owned()))
        );
        // Caches, code cache, logs, and each of the settings files.
        assert_eq!(rows.len(), 7);
        // Only the code cache has nothing else in it.
        let whole: Vec<_> = rows.iter().filter(|row| row.whole.is_some()).collect();
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].path, root.join("Code Cache"));
        let log = rows.iter().find(|row| row.label == "Logs").unwrap();
        let expected = root.join("logs/App.log");
        let moved = log.entries.iter().find(|e| e.path == expected).unwrap();
        trash_one(log, moved, &protected, |path, _file| {
            assert_eq!(path, expected);
            Ok(())
        })
        .unwrap();
        fs::write(&expected, b"changed since review").unwrap();
        let never = |_: &Path, _: &fs_guard::Held| panic!("edited file must stay");
        assert!(trash_one(log, moved, &protected, never).is_err());
        for row in &rows {
            for entry in row.entries.iter().filter(|e| e.path != expected) {
                trash_one(row, entry, &protected, |_, _| Ok(())).unwrap();
            }
        }
        assert_eq!(fs::read(&expected).unwrap(), b"changed since review");
        assert!(buckets(&left, &id, &protected, &AtomicBool::new(true)).is_err());
        let other = directory_identity(&fixture.0).unwrap();
        assert!(buckets(&left, &other, &protected, &stop).is_err());
    }

    #[test]
    fn a_cache_goes_as_one_folder_unless_something_in_it_changed() {
        let fixture = Fixture::new();
        let root = fixture.0.join("canvas");
        for name in ["a/b/one", "two", "index.db"] {
            file(&root.join(name));
        }
        fs::create_dir(root.join("empty")).unwrap();
        let protected = protected(&fixture);
        let stop = AtomicBool::new(false);
        let id = directory_identity(&root).unwrap();
        let left = Left {
            app: 0,
            path: root.clone(),
            cache: true,
        };
        let rows = buckets(&left, &id, &protected, &stop).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].label, rows[0].entries.len()), ("Caches", 3));
        let moved = std::cell::Cell::new(false);
        let transfer = |path: &Path, _: &fs_guard::Held, check: &dyn Fn() -> bool| {
            assert!(path == root && check());
            moved.set(true);
            Ok(())
        };
        trash_whole(&rows[0], &protected, &stop, transfer).unwrap();
        assert!(moved.get());
        file(&root.join("empty/new"));
        assert!(trash_whole(&rows[0], &protected, &stop, |_, _, _| panic!()).is_err());
        // Other apps could have put something here.
        file(&root.join("Login data"));
        let rows = buckets(&left, &id, &protected, &stop).unwrap();
        assert!(rows[0].whole.is_none() && rows[0].entries.len() == 4);
    }
}
