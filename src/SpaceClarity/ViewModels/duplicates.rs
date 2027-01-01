//! The search for duplicate files and folders. The list belongs to one search.
//! Only its own files can be chosen, and one copy in every group always stays.
//! If the others become hard links, one stays on every drive.
use super::{DuplicateData, DuplicateItem, DuplicateRow, Event, MainWindow, Shared};
use crate::Core::{
    catalog::{self, LeftOut},
    engine::duplicates::{
        self, Choice, Found, Group, Merged, Private, SAMPLED, Search, Twin, Watch,
    },
    format_bytes,
    localise::{diagnostic, file_count, t},
    number,
    platform::{self, drives},
    spacemap::{EXCLUDED, safe_display},
    storage,
};
use slint::{ComponentHandle, Model, ModelNotify, ModelRc, ModelTracker, SharedString, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, UNIX_EPOCH},
};

const KIB: u64 = 1 << 10;
/// The smallest files to compare. Zero takes every file that isn't empty.
const SIZES: [u64; 5] = [0, 100 * KIB, KIB * KIB, 10 * KIB * KIB, 100 * KIB * KIB];

type Pick = io::Result<Option<PathBuf>>;

struct Worker {
    stop: Arc<AtomicBool>,
    watch: Arc<Watch>,
    options: Options,
    task: JoinHandle<Result<Option<Found>, &'static str>>,
}

/// The place, the smallest size, and whether samples are enough.
type Options = (Place, usize, bool);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Trash,
    Hard,
    Symbolic,
}

/// The list as the window shows it: a heading for each group, then its copies.
/// Rows are made as they come into view, however many files there are.
struct Rows {
    found: Found,
    /// What is listed for the action that is chosen.
    groups: Vec<Group>,
    /// The row of each group's heading.
    starts: Vec<usize>,
    count: usize,
    picked: RefCell<Vec<Vec<bool>>>,
    /// Folders that are chosen. What is in them goes along.
    folders: RefCell<HashSet<PathBuf>>,
    /// Chosen copies become hard links to one that stays on the same drive.
    links: Cell<Mode>,
    /// Whether the drives of these files can have links.
    linkable: HashMap<u64, bool>,
    notify: ModelNotify,
}

impl Rows {
    fn new(found: Found, links: Mode, can_link: impl Fn(&Path) -> bool) -> Self {
        let groups = found.listed(links != Mode::Trash);
        let mut count = 0;
        let starts = groups
            .iter()
            .map(|group| {
                let start = count;
                count += 1 + group.twins.len();
                start
            })
            .collect();
        let picked = groups
            .iter()
            .map(|group| vec![false; group.twins.len()])
            .collect();
        let mut linkable = HashMap::new();
        for twin in groups.iter().flat_map(|group| &group.twins) {
            let drive = linkable.entry(twin.drive());
            drive.or_insert_with(|| can_link(twin.path()));
        }
        Self {
            found,
            groups,
            starts,
            count,
            picked: RefCell::new(picked),
            folders: RefCell::default(),
            links: Cell::new(links),
            linkable,
            notify: ModelNotify::default(),
        }
    }

    /// Whether a copy can go as is chosen. Some drives have no links.
    fn fitting(&self, twin: &Twin) -> bool {
        let linkable = || self.linkable.get(&twin.drive()) != Some(&false);
        self.links.get() == Mode::Trash || linkable()
    }

    /// Whether a copy goes along with a folder that is chosen.
    fn carried(&self, twin: &Twin) -> bool {
        let folders = self.folders.borrow();
        let mut above = twin.path().ancestors().skip(1);
        !folders.is_empty() && above.any(|folder| folders.contains(folder))
    }

    /// Whether this copy could go while another one stays.
    fn spare(&self, group: &Group, picked: &[bool], copy: usize) -> bool {
        let free = |twin: &&Twin| !twin.stays() && !self.carried(twin);
        let Some(twin) = group.twins.get(copy).filter(free) else {
            return false;
        };
        let links = self.links.get() == Mode::Hard;
        self.fitting(twin)
            && group
                .twins
                .iter()
                .zip(picked)
                .enumerate()
                .any(|(i, (other, &picked))| {
                    i != copy
                        && !picked
                        && !self.carried(other)
                        && (!links || other.drive() == twin.drive())
                })
    }

    /// Whether this copy can be chosen, or chosen no longer.
    fn free(&self, group: &Group, picked: &[bool], copy: usize) -> bool {
        picked.get(copy).is_some_and(|&picked| picked) || self.spare(group, picked, copy)
    }

    /// Whether the list for this action has the same rows as the one now.
    fn fits(&self, links: Mode) -> bool {
        let files = |links| links != Mode::Trash;
        self.found.folders.is_empty() || files(links) == files(self.links.get())
    }

    /// Change what happens to the chosen copies. Those that it can't happen
    /// to are chosen no longer.
    fn set_links(&self, links: Mode) {
        if self.links.replace(links) == links {
            return;
        }
        self.settle();
        self.notify.reset();
    }

    /// Remember which folders are chosen.
    fn note_folders(&self) {
        let picked = self.picked.borrow();
        let folders = self.groups.iter().zip(picked.iter());
        let folders = folders.filter(|(group, _)| group.inside > 0);
        let chosen = folders.flat_map(|(group, picked)| group.twins.iter().zip(picked));
        let chosen = chosen.filter(|&(_, &picked)| picked);
        *self.folders.borrow_mut() = chosen.map(|(twin, _)| twin.path().to_owned()).collect();
    }

    /// Only copies that can go stay chosen. Folders come first, because what
    /// is in them goes along.
    fn settle(&self) {
        for folders in [true, false] {
            self.note_folders();
            let mut picked = self.picked.borrow_mut();
            let groups = self.groups.iter().zip(picked.iter_mut());
            for (group, picked) in groups.filter(|(group, _)| (group.inside > 0) == folders) {
                for copy in 0..picked.len() {
                    picked[copy] = picked[copy] && self.spare(group, picked, copy);
                }
            }
        }
    }

    /// Choose what is chosen in another list of the same files. A folder goes
    /// if all of its files do, and they go if it does.
    fn choose_like(&self, other: &Self) {
        let mut chosen: HashSet<&Path> = HashSet::new();
        let mut folders: HashMap<&Path, bool> = HashMap::new();
        for group in self.groups.iter().filter(|group| group.inside > 0) {
            folders.extend(group.twins.iter().map(|twin| (twin.path(), true)));
        }
        let mut seen: HashSet<&Path> = HashSet::new();
        for (group, picked) in other.groups.iter().zip(other.picked.borrow().iter()) {
            for (twin, &picked) in group.twins.iter().zip(picked) {
                if picked {
                    chosen.insert(twin.path());
                }
                for above in twin.path().ancestors().skip(1) {
                    if let Some((&folder, all)) = folders.get_key_value(above) {
                        let all = *all && picked;
                        folders.insert(folder, all);
                        seen.insert(folder);
                    }
                }
            }
        }
        let whole = folders.into_iter().filter(|&(_, all)| all);
        chosen.extend(
            whole
                .map(|(folder, _)| folder)
                .filter(|folder| seen.contains(folder)),
        );
        for (group, picked) in self.groups.iter().zip(self.picked.borrow_mut().iter_mut()) {
            for (twin, picked) in group.twins.iter().zip(picked) {
                *picked = twin.path().ancestors().any(|path| chosen.contains(path));
            }
        }
        self.settle();
    }

    /// What the list says about a copy.
    fn state(&self, group: &Group, picked: &[bool], copy: usize) -> &'static str {
        let twin = &group.twins[copy];
        let links = self.links.get() == Mode::Hard;
        if picked[copy] || self.carried(twin) {
            return match self.links.get() {
                Mode::Hard => "Hard link",
                Mode::Symbolic => "Symbolic link",
                Mode::Trash => "Trash",
            };
        }
        if twin.fixed() {
            return "Read-only";
        }
        let alone = || {
            let same = |other: &&Twin| other.drive() == twin.drive();
            group.twins.iter().filter(same).count() < 2
        };
        if links && alone() {
            "Other drive"
        } else if !self.fitting(twin) {
            "No links"
        } else {
            "Stays"
        }
    }

    fn toggle(&self, group: usize, copy: usize) {
        let Some(files) = self.groups.get(group) else {
            return;
        };
        {
            let mut picked = self.picked.borrow_mut();
            let picked = &mut picked[group];
            if !self.free(files, picked, copy) {
                return;
            }
            picked[copy] = !picked[copy];
        }
        if files.inside > 0 {
            self.settle();
            return self.notify.reset();
        }
        // The last copy that stays can't be chosen, so its neighbours decide.
        for row in 1..=files.twins.len() {
            self.notify.row_changed(self.starts[group] + row);
        }
    }

    fn choose(&self, extras: bool) {
        for (group, picked) in self.groups.iter().zip(self.picked.borrow_mut().iter_mut()) {
            picked.fill(false);
            if extras {
                let links = self.links.get() == Mode::Hard;
                for copy in group.extras(links) {
                    picked[copy] = self.fitting(&group.twins[copy]);
                }
            }
        }
        self.settle();
        self.notify.reset();
    }

    /// The number of files in the chosen copies and their size.
    fn totals(&self) -> (u64, u64) {
        let picked = self.picked.borrow();
        self.groups
            .iter()
            .zip(picked.iter())
            .fold((0, 0u64), |(files, bytes), (group, picked)| {
                let count = picked.iter().filter(|&&chosen| chosen).count() as u64;
                (
                    files + group.files() * count,
                    bytes.saturating_add(group.bytes.saturating_mul(count)),
                )
            })
    }

    /// What all copies on the list but one of each take up.
    fn extra(&self) -> u64 {
        let extra = self.groups.iter().map(Group::extra);
        extra.fold(0, u64::saturating_add)
    }

    /// What is chosen, in the order in which it goes: folders before the ones
    /// inside them, and files last. A folder is compared with one that is
    /// still complete that way.
    fn choices(&self) -> Vec<Choice> {
        let mut order: HashMap<&Path, usize> = HashMap::new();
        for (index, group) in self.found.folders.iter().enumerate() {
            order.extend(group.twins.iter().map(|twin| (twin.path(), index)));
        }
        let picked = self.picked.borrow();
        let mut chosen: Vec<_> = self
            .groups
            .iter()
            .zip(picked.iter())
            .filter(|(_, picked)| picked.contains(&true))
            .collect();
        chosen.sort_by_key(|(group, _)| {
            let folder = group.twins.first().filter(|_| group.inside > 0);
            folder.map_or(usize::MAX, |twin| {
                order.get(twin.path()).map_or(0, |&at| at)
            })
        });
        chosen
            .into_iter()
            .map(|(group, picked)| {
                let part = |chosen: bool| {
                    group
                        .twins
                        .iter()
                        .zip(picked)
                        .filter(move |&(_, &picked)| picked == chosen)
                        .map(|(twin, _)| twin.clone())
                };
                let staying = part(false).chain(group.covered.iter().cloned());
                Choice {
                    symbolic: self.links.get() == Mode::Symbolic,
                    bytes: group.bytes,
                    inside: group.inside,
                    going: part(true).collect(),
                    staying: staying.filter(|twin| !self.carried(twin)).collect(),
                }
            })
            .collect()
    }
}

/// A file's name and the folder it is in, for display only.
fn parts(path: &Path) -> (SharedString, SharedString) {
    let text = safe_display(&path.to_string_lossy());
    let split = text.rfind('/').map_or(0, |at| at + 1);
    let folder = match text[..split].trim_end_matches('/') {
        "" => &text[..split],
        folder => folder,
    };
    (text[split..].into(), folder.into())
}

impl Model for Rows {
    type Data = DuplicateRow;

    fn row_count(&self) -> usize {
        self.count
    }

    fn row_data(&self, row: usize) -> Option<DuplicateRow> {
        if row >= self.count {
            return None;
        }
        let index = self.starts.partition_point(|&start| start <= row) - 1;
        let group = &self.groups[index];
        let Some(copy) = (row - self.starts[index]).checked_sub(1) else {
            let copies = t(match (group.inside > 0, group.probable) {
                (true, true) => "{} probably identical folders",
                (true, false) => "{} identical folders",
                (false, true) => "{} probable copies",
                (false, false) => "{} copies",
            });
            let mut copies = copies.replacen("{}", &number(group.twins.len() as u128), 1);
            if group.inside > 0 {
                copies = format!("{copies}   ·   {}", file_count(group.inside));
            }
            let each = t("{} each").replacen("{}", &format_bytes(group.bytes), 1);
            return Some(DuplicateRow {
                heading: true,
                group: index as i32,
                copy: -1,
                title: format!("{copies}   ·   {each}").into(),
                note: t("{} extra")
                    .replacen("{}", &format_bytes(group.extra()), 1)
                    .into(),
                ..Default::default()
            });
        };
        let twin = group.twins.get(copy)?;
        let picked = self.picked.borrow();
        let picked = &picked[index];
        let (title, detail) = parts(twin.path());
        let day = twin
            .since()
            .duration_since(UNIX_EPOCH)
            .map_or_else(|_| "—".into(), |time| storage::local_day(time.as_secs()));
        let state = t(self.state(group, picked, copy));
        let carried = self.carried(twin);
        Some(DuplicateRow {
            heading: false,
            group: index as i32,
            copy: copy as i32,
            title,
            detail,
            note: format!("{day}   ·   {state}").into(),
            picked: picked[copy] || carried,
            enabled: !carried && self.free(group, picked, copy),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

/// Where to look for duplicates.
#[derive(Clone, PartialEq)]
enum Place {
    /// The signed-in user's own folders, such as Documents.
    Personal,
    AllDrives,
    Drive(PathBuf),
    Folder(PathBuf),
}

impl Place {
    /// The folders to search. One that Settings leaves out is only searched
    /// if somebody chose it for that.
    fn searched(
        &self,
        mut folders: Vec<PathBuf>,
        without: &LeftOut,
    ) -> Result<Vec<PathBuf>, &'static str> {
        if matches!(self, Self::Personal | Self::AllDrives) {
            folders.retain(|folder| !without.covers(folder));
            if folders.is_empty() {
                return Err(EXCLUDED);
            }
        }
        Ok(folders)
    }

    fn name(&self, demo: bool) -> String {
        match self {
            Self::Personal => t("Personal folders"),
            Self::AllDrives => t("All drives"),
            Self::Drive(path) => super::map::drive_name(path, demo),
            Self::Folder(path) => safe_display(&path.to_string_lossy()),
        }
    }

    fn note(&self) -> String {
        t(match self {
            Self::Personal => "Desktop, Documents, Downloads, Music, Pictures and Videos",
            Self::AllDrives => "Every drive in this PC",
            Self::Drive(_) => "The whole drive",
            Self::Folder(_) => "This folder and the folders inside it",
        })
    }
}

pub(super) struct DuplicateState {
    demo: bool,
    /// The drives in this PC, without those of the network.
    drives: Vec<PathBuf>,
    /// The places as the window lists them.
    places: Vec<Place>,
    /// A folder the user picked. It comes last in the list.
    folder: Option<PathBuf>,
    place: Place,
    size: usize,
    /// Read only samples of the largest files.
    samples: bool,
    /// Replace the chosen copies with links instead of removing them.
    links: Mode,
    /// The options of the search on display.
    searched: Option<Options>,
    picker: Option<mpsc::Receiver<Pick>>,
    worker: Option<Worker>,
    rows: Option<Rc<Rows>>,
    status: Option<&'static str>,
    generation: u64,
}

impl Drop for DuplicateState {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Relaxed);
            let _ = worker.task.join();
        }
    }
}

impl DuplicateState {
    pub(super) fn new(demo: bool) -> Self {
        Self {
            demo,
            drives: Vec::new(),
            places: Vec::new(),
            folder: None,
            place: Place::Personal,
            size: 2,
            samples: false,
            links: Mode::Trash,
            searched: None,
            picker: None,
            worker: None,
            rows: None,
            status: None,
            generation: 0,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    fn install(&mut self, w: &MainWindow, found: Found) {
        self.generation = self.generation.wrapping_add(1);
        let demo = self.demo;
        let can_link = |path: &Path| demo || drives::has_links(path);
        self.rows = Some(Rc::new(Rows::new(found, self.links, can_link)));
        let ui = w.global::<DuplicateData>();
        ui.set_revision(ui.get_revision().wrapping_add(1));
    }

    /// Another action can need another list: folders can't become links.
    fn relist(&mut self, w: &MainWindow) {
        let Some(rows) = self.rows.clone() else {
            return;
        };
        if rows.fits(self.links) {
            return rows.set_links(self.links);
        }
        self.install(w, rows.found.clone());
        if let Some(new) = &self.rows {
            new.choose_like(&rows);
        }
    }

    /// Take files that are no longer there off the list.
    pub(super) fn remove(&mut self, w: &MainWindow, gone: &HashSet<PathBuf>) {
        let left = self.rows.as_ref().map(|rows| rows.found.without(gone));
        if let Some(left) = left {
            self.install(w, left);
        }
    }

    /// Copies became other names for files that stay.
    pub(super) fn merged(&mut self, w: &MainWindow, merged: &Merged) {
        let left = self.rows.as_ref().map(|rows| rows.found.after(merged));
        if let Some(left) = left {
            self.install(w, left);
        }
    }

    fn start(&mut self, w: &MainWindow) {
        if self.worker.is_some() || self.picker.is_some() {
            return;
        }
        self.status = None;
        let demo = self.demo;
        let least = SIZES[self.size.min(SIZES.len() - 1)];
        let samples = self.samples;
        let options = self.options();
        let place = self.place.clone();
        let chosen = match &self.place {
            Place::Personal => None,
            Place::AllDrives => Some(self.drives.clone()),
            Place::Drive(path) | Place::Folder(path) => Some(vec![path.clone()]),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let watch = Arc::new(Watch::default());
        let (flag, seen) = (stop.clone(), watch.clone());
        let spawned = thread::Builder::new()
            .name("duplicates".into())
            .spawn(move || {
                if demo {
                    return Ok(demo_search(&flag, chosen, least, samples));
                }
                let folders = chosen.unwrap_or_else(catalog::personal_folders);
                if folders.is_empty() {
                    return Err("Your personal folders could not be found.");
                }
                let without = storage::report_scope().unwrap_or_default().left_out();
                let search = Search {
                    folders: place.searched(folders, &without)?,
                    least,
                    samples,
                    without,
                };
                Ok(duplicates::search(&search, &Private::new(), &flag, &seen))
            });
        match spawned {
            Ok(task) => {
                self.worker = Some(Worker {
                    stop,
                    watch,
                    options,
                    task,
                })
            }
            Err(e) => w.set_notice(diagnostic(e).into()),
        }
        self.refresh(w);
    }

    fn options(&self) -> Options {
        (self.place.clone(), self.size, self.samples)
    }

    fn choose_folder(&mut self, w: &MainWindow) {
        if self.worker.is_some() || self.picker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let demo = self.demo;
        let started = thread::Builder::new()
            .name("Choose folder".into())
            .spawn(move || {
                let _ = tx.send(pick_folder(demo));
            });
        match started {
            Ok(_) => self.picker = Some(rx),
            Err(e) => w.set_notice(diagnostic(e).into()),
        }
        self.refresh(w);
    }

    pub(super) fn tick(&mut self, w: &MainWindow) {
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Err(mpsc::TryRecvError::Empty) => (),
                answer => {
                    self.picker = None;
                    match answer.unwrap_or(Ok(None)) {
                        Ok(Some(folder)) => {
                            self.place = Place::Folder(folder.clone());
                            self.folder = Some(folder);
                        }
                        Ok(None) => (),
                        Err(e) => w.set_notice(diagnostic(e).into()),
                    }
                    self.refresh(w);
                }
            }
        }
        let Some(worker) = &self.worker else { return };
        if !worker.task.is_finished() {
            self.progress(w);
            return;
        }
        let Some(worker) = self.worker.take() else {
            return;
        };
        match worker.task.join() {
            Ok(Ok(Some(found))) => {
                self.status = None;
                self.searched = Some(worker.options);
                self.install(w, found);
            }
            Ok(Ok(None)) => self.status = Some("Search cancelled."),
            Ok(Err(reason)) => self.status = Some(reason),
            Err(_) => self.status = Some("The worker stopped unexpectedly. Scan again."),
        }
        self.refresh(w);
    }

    fn progress(&self, w: &MainWindow) {
        let ui = w.global::<DuplicateData>();
        let Some(worker) = &self.worker else {
            return ui.set_known(false);
        };
        let share = worker.watch.share();
        ui.set_known(share.is_some());
        ui.set_share(share.unwrap_or(0.));
        ui.set_activity(
            match share {
                Some(share) => format!("{}  {:.0}%", t("Comparing files…"), share * 100.),
                None => format!(
                    "{}  {}",
                    t("Looking for files…"),
                    file_count(worker.watch.files())
                ),
            }
            .into(),
        );
    }

    pub(super) fn refresh(&mut self, w: &MainWindow) {
        let ui = w.global::<DuplicateData>();
        self.drives = if self.demo {
            vec!["/".into(), crate::Core::demo::DATA.into()]
        } else {
            let mut drives = platform::drives();
            drives.retain(|root| platform::local_capacity_drive(root));
            drives
        };
        let mut places = vec![Place::Personal];
        places.extend((self.drives.len() > 1).then_some(Place::AllDrives));
        places.extend(self.drives.iter().cloned().map(Place::Drive));
        places.extend(self.folder.clone().map(Place::Folder));
        // The place that is chosen stays chosen when a drive comes or goes.
        let place = places.iter().position(|place| *place == self.place);
        if place.is_none() {
            self.place = Place::Personal;
        }
        let names = places.iter().map(|place| place.name(self.demo).into());
        let names: Vec<SharedString> = names.collect();
        self.places = places;
        ui.set_places(ModelRc::new(VecModel::from(names)));
        ui.set_place(place.unwrap_or(0) as i32);
        ui.set_place_note(self.place.note().into());
        let sizes: Vec<SharedString> = SIZES
            .iter()
            .map(|&size| {
                if size == 0 {
                    t("Any size").into()
                } else {
                    format_bytes(size).replace(".0", "").into()
                }
            })
            .collect();
        ui.set_sizes(ModelRc::new(VecModel::from(sizes)));
        ui.set_size(self.size as i32);
        ui.set_samples(self.samples);
        let sampled = format_bytes(SAMPLED).replace(".0", "");
        ui.set_samples_label(
            t("Check only samples of files over {}")
                .replacen("{}", &sampled, 1)
                .into(),
        );
        let actions = [
            "Move to Trash",
            "Replace with hard links",
            "Replace with symbolic links",
        ];
        let actions: Vec<SharedString> = actions.iter().map(|&action| t(action).into()).collect();
        ui.set_actions(ModelRc::new(VecModel::from(actions)));
        ui.set_action(self.links as i32);
        ui.set_demo(self.demo);
        ui.set_live(!self.demo);
        ui.set_ready(self.searched.as_ref() == Some(&self.options()));
        ui.set_busy(self.worker.is_some());
        ui.set_picking(self.picker.is_some());
        ui.set_stopping(
            self.worker
                .as_ref()
                .is_some_and(|worker| worker.stop.load(Ordering::Relaxed)),
        );
        self.progress(w);
        let mut warnings = Vec::new();
        warnings.extend(self.status.map(t));
        let (Some(rows), Some((place, ..))) = (&self.rows, &self.searched) else {
            ui.set_rows(Default::default());
            ui.set_summary(Default::default());
            ui.set_detail(Default::default());
            ui.set_warning(warnings.join("   ·   ").into());
            ui.set_empty(
                t("Find files and folders with the same contents and choose which copies to remove.").into(),
            );
            return self.totals(w);
        };
        let found = &rows.found;
        if found.missed > 0 {
            warnings.push(format!(
                "{}  {}",
                t("Not compared"),
                number(found.missed.into())
            ));
        }
        ui.set_warning(warnings.join("   ·   ").into());
        ui.set_summary(
            t("Extra copies take up {}")
                .replacen("{}", &format_bytes(rows.extra()), 1)
                .into(),
        );
        ui.set_detail(
            format!(
                "{}   ·   {}  {}",
                place.name(self.demo),
                t("Files checked"),
                number(found.files.into())
            )
            .into(),
        );
        ui.set_empty(t("No duplicate files found.").into());
        ui.set_rows(ModelRc::from(rows.clone() as Rc<dyn Model<Data = _>>));
        self.totals(w);
    }

    fn totals(&self, w: &MainWindow) {
        let ui = w.global::<DuplicateData>();
        let (files, bytes) = self.rows.as_ref().map_or((0, 0), |rows| rows.totals());
        ui.set_any(files > 0);
        ui.set_selected(format!("{}   ·   {}", file_count(files), format_bytes(bytes)).into());
    }

    pub(super) fn show_confirm(&self, w: &MainWindow) {
        let Some(rows) = self.rows.as_ref().filter(|_| self.worker.is_none()) else {
            return;
        };
        let review: Vec<_> = rows
            .choices()
            .iter()
            .flat_map(|choice| {
                choice.going.iter().map(|twin| {
                    let (title, detail) = parts(twin.path());
                    let detail = if choice.symbolic {
                        let mut text = safe_display(&twin.path().to_string_lossy());
                        if let Some(target) = choice.staying.first() {
                            text.push_str("  →  ");
                            text.push_str(&safe_display(&target.path().to_string_lossy()));
                        }
                        text.into()
                    } else if choice.inside > 0 {
                        format!("{detail}   ·   {}", file_count(choice.inside)).into()
                    } else {
                        detail
                    };
                    DuplicateItem {
                        title,
                        detail,
                        amount: format_bytes(choice.bytes).into(),
                    }
                })
            })
            .collect();
        if review.is_empty() {
            return;
        }
        let ui = w.global::<DuplicateData>();
        ui.set_review(ModelRc::new(VecModel::from(review)));
        ui.set_confirming(true);
    }

    pub(super) fn close_confirm(&self, w: &MainWindow) {
        let ui = w.global::<DuplicateData>();
        ui.set_confirming(false);
        ui.set_review(Default::default());
    }
}

/// Ask for a folder. Only one that may be searched is returned.
fn pick_folder(demo: bool) -> Pick {
    if demo {
        return Ok(Some(Path::new(crate::Core::demo::DATA).join("Backups")));
    }
    let Some(folder) = rfd::FileDialog::new()
        .set_title(t("Choose folder"))
        .pick_folder()
    else {
        return Ok(None);
    };
    let folder = platform::real_path(&folder);
    if !catalog::local_volume(&folder) {
        return Err(io::Error::other(t(
            "Choose a folder on a drive in this PC.",
        )));
    }
    if Private::new().covers(&folder) {
        return Err(io::Error::other(t(
            "The system, programs, app data and game libraries aren’t searched. Choose another folder.",
        )));
    }
    Ok(Some(folder))
}

/// The drive that most of the chosen copies are on, by their size.
pub(super) fn main_drive(choices: &[Choice], demo: bool) -> Option<drives::Place> {
    let mut sizes: BTreeMap<u64, (u64, &Path)> = BTreeMap::new();
    for choice in choices {
        for twin in &choice.going {
            let (sum, _) = sizes.entry(twin.drive()).or_insert((0, twin.path()));
            *sum = sum.saturating_add(choice.bytes);
        }
    }
    let (_, path) = sizes.into_values().max_by_key(|&(bytes, _)| bytes)?;
    if demo {
        Some(crate::Core::demo::drive_at(path))
    } else {
        // The copy itself may be gone by now.
        drives::Place::of(path.parent()?)
    }
}

/// The demo looks for a moment and then finds the same files every time.
fn demo_search(
    stop: &AtomicBool,
    folders: Option<Vec<PathBuf>>,
    least: u64,
    samples: bool,
) -> Option<Found> {
    for _ in 0..12 {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        thread::sleep(Duration::from_millis(60));
    }
    let folders: Vec<String> = folders
        .unwrap_or_else(|| vec!["/home/demo".into()])
        .iter()
        .map(|folder| format!("{}/", folder.to_string_lossy().trim_end_matches('/')))
        .collect();
    let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
    Some(crate::Core::demo::duplicates(&folders, least, samples))
}

pub(super) fn bind(w: &MainWindow, state: Shared<DuplicateState>, events: mpsc::Sender<Event>) {
    let ui = w.global::<DuplicateData>();
    // Every action gets the window and the state it belongs to.
    macro_rules! on {
        ($method:ident, |$w:ident, $state:ident $(, $arg:ident)*| $body:expr) => {{
            let (weak, state) = (w.as_weak(), state.clone());
            ui.$method(move |$($arg),*| {
                if let Some($w) = weak.upgrade() {
                    let $state = &mut *state.borrow_mut();
                    $body
                }
            });
        }};
    }
    on!(on_options, |w, state| {
        let ui = w.global::<DuplicateData>();
        if state.worker.is_none() {
            let place = usize::try_from(ui.get_place()).ok();
            if let Some(place) = place.and_then(|index| state.places.get(index)) {
                state.place = place.clone();
            }
            state.size = (ui.get_size().max(0) as usize).min(SIZES.len() - 1);
            state.refresh(&w);
        }
    });
    on!(on_toggle_samples, |w, state| {
        if state.worker.is_none() {
            state.samples = !state.samples;
        }
        state.refresh(&w);
    });
    on!(on_act, |w, state, action| {
        if state.worker.is_none() {
            state.links = match action {
                1 => Mode::Hard,
                2 => Mode::Symbolic,
                _ => Mode::Trash,
            };
            state.relist(&w);
        }
        state.refresh(&w);
    });
    on!(on_choose_folder, |w, state| state.choose_folder(&w));
    on!(on_search, |w, state| state.start(&w));
    on!(on_cancel, |w, state| {
        if let Some(worker) = &state.worker {
            worker.stop.store(true, Ordering::Relaxed);
        }
        state.refresh(&w);
    });
    on!(on_toggle, |w, state, group, copy| {
        if let (Some(rows), true) = (&state.rows, state.worker.is_none()) {
            rows.toggle(group.max(0) as usize, copy.max(0) as usize);
        }
        state.totals(&w);
    });
    on!(on_extras, |w, state| {
        if let Some(rows) = &state.rows {
            rows.choose(true);
        }
        state.totals(&w);
    });
    on!(on_clear, |w, state| {
        if let Some(rows) = &state.rows {
            rows.choose(false);
        }
        state.totals(&w);
    });
    let (weak, model) = (w.as_weak(), state.clone());
    ui.on_dismiss(move || {
        if let Some(w) = weak.upgrade() {
            model.borrow().close_confirm(&w);
        }
    });
    let (weak, model) = (w.as_weak(), state.clone());
    ui.on_review_selection(move || {
        if let Some(w) = weak.upgrade() {
            model.borrow().show_confirm(&w);
        }
    });
    let (weak, model) = (w.as_weak(), state.clone());
    ui.on_accept(move || {
        let Some(w) = weak.upgrade() else { return };
        if !w.global::<DuplicateData>().get_confirming() {
            return;
        }
        let state = model.borrow();
        state.close_confirm(&w);
        if let Some(rows) = &state.rows {
            let event = Event::Trash(rows.choices(), state.links != Mode::Trash, state.generation);
            let _ = events.send(event);
        }
    });
    let weak = w.as_weak();
    ui.on_path_action(move |group, copy, open| {
        let Some(w) = weak.upgrade() else { return };
        let state = state.borrow();
        let Some(path) = state.rows.as_ref().and_then(|rows| {
            let group = rows.groups.get(usize::try_from(group).ok()?)?;
            Some(group.twins.get(usize::try_from(copy).ok()?)?.path())
        }) else {
            return;
        };
        if !open {
            w.invoke_copy_text(path.to_string_lossy().as_ref().into());
        } else if !state.demo
            && let Some(folder) = path.parent()
        {
            let folder = folder.to_owned();
            super::hand_over(&w, move || platform::open_folder(&folder));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Rows {
        let found = Found::demo(
            vec![
                (
                    0,
                    100,
                    vec![
                        ("/a", 9, false),
                        ("/b", 5, false),
                        ("/mnt/data/c", 1, false),
                    ],
                ),
                (0, 70, vec![("/x/d", 3, false), ("/x/e", 2, true)]),
            ],
            5,
            false,
        );
        Rows::new(found, Mode::Trash, |_| true)
    }

    #[test]
    fn an_excluded_folder_is_only_searched_if_it_was_chosen() {
        let folders = ["/home/a/Documents", "/home/a/Pictures", "/data"].map(PathBuf::from);
        let searched = |place: Place, without: &[&str]| {
            let without = LeftOut::of(without.iter().map(PathBuf::from).collect());
            place.searched(folders.to_vec(), &without)
        };
        for place in [Place::Personal, Place::AllDrives] {
            assert_eq!(searched(place.clone(), &[]).unwrap(), folders);
            let left = searched(
                place.clone(),
                &["/home/a/Pictures", "/home/a/Documents/Old"],
            );
            assert_eq!(left.unwrap(), [&*folders[0], &*folders[2]]);
            assert_eq!(searched(place.clone(), &["/home"]).unwrap(), folders[2..]);
            assert_eq!(searched(place, &["/home/a", "/data"]), Err(EXCLUDED));
        }
        let chosen = Place::Folder(folders[1].clone());
        assert_eq!(searched(chosen, &["/home/a/Pictures"]).unwrap(), folders);
    }

    #[test]
    fn every_row_belongs_to_its_group() {
        let rows = rows();
        assert_eq!(rows.row_count(), 7);
        let headings: Vec<_> = (0..7)
            .filter(|&row| rows.row_data(row).unwrap().heading)
            .collect();
        assert_eq!(headings, [0, 4]);
        let row = rows.row_data(6).unwrap();
        assert_eq!((row.group, row.copy), (1, 1));
        assert_eq!((row.title.as_str(), row.detail.as_str()), ("e", "/x"));
        assert_eq!(rows.row_data(3).unwrap().detail, "/mnt/data");
        assert!(rows.row_data(7).is_none());
    }

    #[test]
    fn one_copy_can_never_be_chosen() {
        let rows = rows();
        for copy in 0..3 {
            rows.toggle(0, copy);
        }
        assert_eq!(rows.totals(), (2, 200));
        let last = rows.row_data(3).unwrap();
        assert!(!last.picked && !last.enabled);
        // Clearing one frees the others again.
        rows.toggle(0, 0);
        assert!(rows.row_data(3).unwrap().enabled);
        // A read-only copy stays, so the other one may go.
        rows.toggle(1, 1);
        assert_eq!(rows.totals(), (1, 100));
        rows.toggle(1, 0);
        assert_eq!(rows.totals(), (2, 170));
        rows.toggle(9, 9);
        rows.choose(false);
        assert_eq!(rows.totals(), (0, 0));
        assert!(rows.choices().is_empty());
    }

    #[test]
    fn suggested_copies_leave_the_oldest() {
        let rows = rows();
        rows.choose(true);
        let choices = rows.choices();
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].staying.len(), 1);
        assert_eq!(choices[0].staying[0].path(), Path::new("/a"));
        assert_eq!(choices[0].going.len(), 2);
        assert_eq!(choices[1].staying[0].path(), Path::new("/x/e"));
    }

    #[test]
    fn symbolic_links_can_cross_drives_and_leave_the_target_unselected() {
        let rows = rows();
        rows.set_links(Mode::Symbolic);
        rows.choose(true);
        let choices = rows.choices();
        assert!(choices[0].symbolic);
        assert_eq!(choices[0].staying.len(), 1);
        let kept = choices[0].staying[0].drive();
        assert!(choices[0].going.iter().any(|twin| twin.drive() != kept));
        assert!(!rows.row_data(1).unwrap().enabled);
        rows.set_links(Mode::Hard);
        assert!(!rows.choices()[0].symbolic);
        assert!(!rows.row_data(3).unwrap().picked);
    }

    #[test]
    fn a_hard_link_needs_a_copy_that_stays_on_the_same_drive() {
        let rows = rows();
        rows.toggle(0, 0);
        rows.toggle(0, 2);
        rows.toggle(1, 0);
        // The only copy on D: can't become a link. The others can.
        rows.set_links(Mode::Hard);
        assert_eq!(rows.totals(), (2, 170));
        let row = |row: usize| rows.row_data(row).unwrap();
        assert!(row(3).note.ends_with("Other Drive") && !row(3).enabled);
        assert!(row(1).note.ends_with("Hard Link") && row(1).picked);
        assert!(row(2).note.ends_with("Stays") && !row(2).enabled);
        rows.toggle(0, 1);
        assert_eq!(rows.totals(), (2, 170));
        rows.set_links(Mode::Trash);
        assert!(row(3).enabled && row(1).note.ends_with("Trash"));
        // One stays on every drive that has several.
        let found = Found::demo(
            vec![(
                0,
                100,
                vec![
                    ("/a", 9, false),
                    ("/b", 8, false),
                    ("/mnt/data/c", 7, false),
                    ("/mnt/data/d", 6, false),
                ],
            )],
            4,
            false,
        );
        let rows = Rows::new(found.clone(), Mode::Hard, |_| true);
        rows.choose(true);
        let choices = rows.choices();
        let paths: Vec<_> = choices[0].going.iter().map(Twin::path).collect();
        assert_eq!(paths, [Path::new("/b"), Path::new("/mnt/data/d")]);
        let main = main_drive(&choices, true).unwrap();
        assert!(["/", "/mnt/data"].contains(&main.name()));
        // Some drives have none at all.
        for links in [Mode::Hard, Mode::Symbolic] {
            let on_system = |path: &Path| !path.starts_with("/mnt/data");
            let rows = Rows::new(found.clone(), links, on_system);
            rows.choose(true);
            assert!(rows.row_data(3).unwrap().note.ends_with("No Links"));
            assert!(!rows.row_data(4).unwrap().enabled);
            rows.toggle(0, 2);
            assert_eq!(rows.totals(), (1, 100));
            rows.set_links(Mode::Trash);
            assert!(rows.row_data(4).unwrap().enabled);
        }
    }

    /// Two equal folders, and a third copy of a file that is in both.
    fn with_folders(links: Mode) -> Rows {
        let found = Found::demo(
            vec![
                (3, 100, vec![("/a/H", 9, false), ("/b/H", 5, false)]),
                (
                    0,
                    40,
                    vec![
                        ("/a/H/f", 9, false),
                        ("/b/H/f", 5, false),
                        ("/c/f", 1, false),
                    ],
                ),
                (0, 30, vec![("/a/H/g", 9, false), ("/b/H/g", 5, false)]),
            ],
            7,
            false,
        );
        Rows::new(found, links, |_| true)
    }

    fn going(rows: &Rows) -> Vec<(String, Vec<String>)> {
        let name = |twin: &Twin| twin.path().to_str().unwrap().to_owned();
        let choices = rows.choices();
        let each = choices.iter().flat_map(|choice| {
            let staying: Vec<_> = choice.staying.iter().map(name).collect();
            let going = choice.going.iter().map(name);
            going.map(move |going| (going, staying.clone()))
        });
        each.collect()
    }

    fn pairs(list: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let pair = |&(going, staying): &(&str, &[&str])| (going.to_owned(), owned(staying));
        list.iter().map(pair).collect()
    }

    #[test]
    fn a_copy_of_a_folder_is_one_row_and_its_files_go_with_it() {
        let rows = with_folders(Mode::Trash);
        // The file in the copy isn't listed, and the one with no other copy
        // than that isn't either.
        assert_eq!(rows.row_count(), 3 + 3);
        let title = rows.row_data(0).unwrap().title;
        assert!(
            title.starts_with("2 identical folders   ·   3 files"),
            "{title}"
        );
        assert_eq!(rows.extra(), 140);
        rows.choose(true);
        assert_eq!(rows.totals(), (4, 140));
        let expected: [(&str, &[&str]); 2] = [("/b/H", &["/a/H"]), ("/c/f", &["/a/H/f"])];
        assert_eq!(going(&rows), pairs(&expected));
        // If the older folder goes, its files go along.
        rows.choose(false);
        rows.toggle(1, 1);
        assert_eq!(rows.totals(), (1, 40));
        rows.toggle(0, 0);
        assert_eq!(rows.totals(), (3, 100));
        let row = |row: usize| rows.row_data(row).unwrap();
        assert!(row(4).picked && !row(4).enabled);
        assert!(row(4).note.ends_with("Trash"));
        assert!(!row(5).picked && !row(5).enabled);
        assert_eq!(going(&rows), pairs(&[("/a/H", &["/b/H"])]));
        rows.toggle(1, 0);
        rows.toggle(1, 1);
        assert_eq!(rows.totals(), (3, 100));
        rows.toggle(0, 0);
        assert!(row(4).enabled && row(5).enabled && !row(4).picked);
        // Both folders can never go.
        rows.toggle(0, 1);
        rows.toggle(0, 0);
        assert_eq!(rows.totals(), (3, 100));
    }

    #[test]
    fn a_choice_is_kept_when_folders_become_files() {
        let bin = with_folders(Mode::Trash);
        assert!(!bin.fits(Mode::Hard) && bin.fits(Mode::Trash));
        bin.toggle(0, 1);
        let links = with_folders(Mode::Hard);
        assert!(links.fits(Mode::Symbolic) && !links.fits(Mode::Trash));
        assert_eq!(links.row_count(), 4 + 3);
        links.choose_like(&bin);
        let expected: [(&str, &[&str]); 2] =
            [("/b/H/f", &["/a/H/f", "/c/f"]), ("/b/H/g", &["/a/H/g"])];
        assert_eq!(going(&links), pairs(&expected));
        let again = with_folders(Mode::Trash);
        again.choose_like(&links);
        assert_eq!(going(&again), pairs(&[("/b/H", &["/a/H"])]));
        // One file isn't a folder.
        links.toggle(1, 1);
        again.choose_like(&links);
        assert_eq!(again.totals(), (0, 0));
    }

    #[test]
    fn files_that_were_only_sampled_are_called_probable() {
        let copies = || vec![("/a", 9, false), ("/b", 5, false)];
        let groups = vec![(0, SAMPLED + 1, copies()), (0, SAMPLED, copies())];
        let rows = Rows::new(Found::demo(groups, 4, true), Mode::Trash, |_| true);
        assert!(
            rows.row_data(0)
                .unwrap()
                .title
                .starts_with("2 probable copies")
        );
        assert!(rows.row_data(3).unwrap().title.starts_with("2 copies"));
    }
}
