//! Read-only discovery. Only actions that SpaceClarity defines itself can come
//! out of this catalogue.
use crate::Core::{
    engine::fs_guard::regular_absolute,
    platform::{
        desktop::Folders,
        drives::{self, Place},
        files,
    },
    spacemap::{DirGuard, hold_directories, revalidate_directories},
};
use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

mod apps;
mod custom;
mod developer;
pub(crate) mod guarded;
mod leftovers;
mod look;
mod models;
pub(crate) mod old;
mod programs;
mod projects;
pub(crate) mod steam;
mod system;

pub(crate) use apps::{installed_folders, program_places};
pub(crate) use custom::{
    CleanupRule, LeftOut, MAX_LEFT_OUT, ScanScope, accepts_custom, valid_rule_folder,
};
pub(crate) use developer::prune_docker_cache;
pub(crate) use leftovers::{Left, uninstalled_folders};
pub(crate) use projects::{
    accepts_project_file, all_or_nothing, enters_folder, goes_first, makes_read_only,
    removes_folder, standard_project_folder, valid_project_folder,
};
pub(crate) use system::SystemTarget;

pub(crate) const MODELS: &str = "AI models";
pub(crate) const PROJECTS: &str = "Project build files";
pub(crate) const DEVELOPERS: &str = "Developer caches";
pub(crate) const CUSTOM: &str = "Your rules";
pub(crate) const SYSTEM: &str = "System leftovers";
pub(crate) const OLD: &str = "Old system files";
const TEMPORARY: &str = "Temporary";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Action {
    Tree,
    /// Fixed places of the system. Only files that were reviewed can go, and
    /// an administrator has to allow it.
    System,
    /// Rebuildable cache trees eligible for the read-only cache setting.
    Cache,
    /// The whole browser profile of Steam, with cookies and saved sessions.
    LauncherProfile,
    Installer,
    LargeDownload,
    /// An old folder that matches no installed app. Always needs a review.
    Leftover,
    /// Files in a personal folder that match one of the person's own rules.
    /// They always go to the Trash.
    OwnFiles,
    /// Informational rows without a live inventory never authorise removal.
    InspectOnly,
    Trash,
    Steam(u32),
    DockerCache,
    /// Packages of the system that nothing needs any more, such as an old
    /// kernel. Its own package manager removes them.
    Packages,
    /// Runtimes that no Flatpak app needs.
    Flatpak,
    /// An earlier version of a Snap app.
    Snap,
}

impl Action {
    pub fn is_download(self) -> bool {
        matches!(self, Self::Installer | Self::LargeDownload)
    }

    pub fn can_trash(self) -> bool {
        self.is_download() || matches!(self, Self::Leftover | Self::OwnFiles)
    }

    /// Whether this goes to the Trash, with the choice from Settings.
    pub fn trashes(self, setting: bool) -> bool {
        self == Self::OwnFiles || (setting && self.can_trash())
    }

    pub fn inspect_only(self) -> bool {
        self == Self::InspectOnly
    }

    /// Something that another program removes as a whole.
    pub fn handed_over(self) -> bool {
        matches!(
            self,
            Self::Steam(_) | Self::DockerCache | Self::Packages | Self::Flatpak | Self::Snap
        )
    }

    pub fn needs_review(self) -> bool {
        self.inspect_only()
            || self.can_trash()
            || self.handed_over()
            || matches!(self, Self::System | Self::Trash | Self::LauncherProfile)
    }

    pub fn directory(self) -> bool {
        matches!(
            self,
            Self::Tree
                | Self::System
                | Self::Cache
                | Self::Leftover
                | Self::LauncherProfile
                | Self::OwnFiles
        )
    }

    pub fn removes_files(self) -> bool {
        self.directory() || self.is_download()
    }
}

/// Groups whose item labels are names found on disk or in a Steam manifest.
/// A saved report keeps the group, so it identifies these names after a scan.
const LITERAL_GROUPS: [&str; 8] = [
    CUSTOM,
    MODELS,
    PROJECTS,
    "Old installers",
    "Large downloads",
    "Leftover app folders",
    "Unverified app folders",
    "Steam games",
];

pub(crate) fn literal_group(group: &str) -> bool {
    LITERAL_GROUPS.contains(&group)
}

/// A literal name is never looked up as interface text, even if it matches a
/// translated label. Characters that could hide or reorder it are made visible.
pub(crate) fn display_label(label: &str, literal: bool) -> String {
    if literal {
        crate::Core::spacemap::safe_display(label)
    } else {
        crate::Core::localise::t(label)
    }
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: String,
    pub label: String,
    pub detail: String,
    /// Snapshot for the review screen. Never authorises an operation.
    pub running: bool,
    pub path: PathBuf,
    pub action: Action,
    pub group: String,
    pub default_selected: bool,
    pub min_age_days: u64,
    pub min_bytes: u64,
    pub reach: Reach,
}

/// What an entry covers in its folder, apart from what its kind says.
#[derive(Clone, Debug, Default)]
pub struct Reach {
    /// The only files or folders in it that it is for, if their names don't
    /// tell.
    pub files: Vec<PathBuf>,
    /// One of Your Rules can include the folders inside.
    pub subfolders: bool,
    /// Folders inside that Settings leaves out.
    pub without: Vec<PathBuf>,
    /// What a package manager removes.
    pub packages: Vec<String>,
}

impl Rule {
    /// Whether it only goes as a whole, with this folder inside.
    fn whole_with(&self, folder: &Path) -> bool {
        !self.action.removes_files()
            || matches!(self.action, Action::Leftover | Action::LauncherProfile)
            || all_or_nothing(self)
            || (self.group != TEMPORARY
                && self.reach.files.iter().any(|file| underneath(file, folder)))
    }

    /// Whether it belongs to the system and not to this account. Removing it
    /// takes the rights of an administrator, and its own list of such places.
    pub(crate) fn of_system(&self) -> bool {
        match self.action {
            Action::System | Action::Packages | Action::Snap => true,
            Action::Flatpak => self.reach.packages.iter().any(|name| name == old::SYSTEM),
            _ => false,
        }
    }

    /// Shape check in addition to exact live rule, root and file identity checks.
    pub(crate) fn system_target(&self) -> Option<SystemTarget> {
        SystemTarget::of(self)
    }

    pub(crate) fn leftover_target(&self) -> bool {
        self.action == Action::Leftover
            && matches!(
                self.group.as_str(),
                "Leftover app folders" | "Unverified app folders"
            )
            && !self.default_selected
            && self.min_age_days == LEFTOVER_DAYS
            && self.min_bytes == LEFTOVER_BYTES
            && self.path.file_name().and_then(|s| s.to_str()) == Some(self.label.as_str())
    }

    /// The label is a name found on disk or in a Steam manifest, not interface text.
    pub fn literal_label(&self) -> bool {
        matches!(self.group.as_str(), PROJECTS | MODELS | CUSTOM)
            || matches!(
                self.action,
                Action::Installer | Action::LargeDownload | Action::Leftover | Action::Steam(_)
            )
    }

    /// The label as the interface shows it. Never use it to locate anything:
    /// every filesystem operation uses `path`.
    pub fn display_label(&self) -> String {
        display_label(&self.label, self.literal_label())
    }

    pub fn requires_review(&self) -> bool {
        self.action.needs_review()
            || matches!(
                self.group.as_str(),
                SYSTEM | OLD | PROJECTS | DEVELOPERS | MODELS | CUSTOM
            )
    }

    /// Low-risk defaults eligible for automated plans. The cleanup viewer
    /// handles the reviewed Trash inventory separately.
    pub fn auto_selectable(&self) -> bool {
        self.default_selected && !self.requires_review() && self.action.removes_files()
    }

    #[cfg(test)]
    pub fn weekly(&self) -> bool {
        self.auto_selectable()
            && matches!(
                self.group.as_str(),
                TEMPORARY | "Browsers" | "Applications" | "Crash reports"
            )
    }
}

/// Take what Settings leaves out of scans off the list.
fn leave_out(rules: &mut Vec<Rule>, folders: &[PathBuf]) {
    rules.retain_mut(|rule| {
        // The Trash isn't in one place.
        rule.path.as_os_str().is_empty()
            || folders.iter().all(|folder| {
                if underneath(&rule.path, folder) {
                    return false;
                }
                if !underneath(folder, &rule.path) {
                    return true;
                }
                let part = !rule.whole_with(folder);
                if part {
                    rule.reach.without.push(folder.clone());
                }
                part
            })
    });
}

/// Whether a link may go that is in the place of this rule. What it leads to
/// always stays.
pub(crate) fn takes_links(rule: &Rule) -> bool {
    matches!(
        rule.action,
        Action::Tree | Action::Cache | Action::LauncherProfile | Action::System
    ) && rule.group != CUSTOM
}

/// When a download was last used: the latest of its dates. A copy or an edit
/// starts anew, so this isn't the date of the download.
pub(crate) fn last_use(file: impl std::os::fd::AsFd, action: Action) -> io::Result<SystemTime> {
    let look = files::look(file)?;
    Ok(last_touched(&look, action == Action::LargeDownload))
}

fn last_touched(look: &files::Look, read_too: bool) -> SystemTime {
    let mut last = look.changed().max(look.born());
    if read_too {
        last = last.max(look.read());
    }
    SystemTime::UNIX_EPOCH + Duration::from_nanos(last)
}

pub(crate) const LAUNCHER_DETAIL: &str = "Clears the entire launcher browser cache, including cookies and saved sessions. You may need to sign in again.";
const REBUILT: &str = "Rebuildable cached files. Close the application to release files in use.";
const MIB: u64 = 1024 * 1024;
const DAY: u64 = 86_400;
const LEFTOVER_DAYS: u64 = 90;
const LEFTOVER_BYTES: u64 = 50 * MIB;
const INSTALLER_DAYS: u64 = 7;
const DOWNLOAD_DAYS: u64 = 30;
const LARGE_DOWNLOAD: u64 = 250 * MIB;
// Exact disposable leaves only. A Chromium profile also contains passwords,
// offline application data, signed-in sessions and extension storage.
const CACHE_NAMES: [&str; 3] = ["Cache", "Code Cache", "GPUCache"];
const GRAPHICS_NAMES: [&str; 7] = [
    "ShaderCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GPUPersistentCache",
];

fn web_leaf(name: &str) -> bool {
    CACHE_NAMES
        .into_iter()
        .chain(GRAPHICS_NAMES)
        .any(|part| name == part)
}

fn private_web_data(name: &str) -> bool {
    [
        "Local Storage",
        "Session Storage",
        "IndexedDB",
        "Network",
        "Service Worker",
        "File System",
        "Saved Games",
        "Saves",
        "Storage",
        "Extensions",
        "Accounts",
        "Cookies",
        "Login Data",
        "User Data Backup",
        "Saved",
        "SaveGames",
        "Game Data",
        "Downloads",
        "Documents",
        "Archive",
        "Archives",
        "Backup",
        "Backups",
    ]
    .iter()
    .any(|protected| name.eq_ignore_ascii_case(protected))
}

/// Browser test runs can leave a real profile under a project or package
/// store. Keep its data and SQLite sidecars even inside an eligible cache.
fn browser_profile_component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = ["-journal", "-shm", "-wal"]
        .into_iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .unwrap_or(&lower);
    matches!(
        base,
        "user data"
            | "user-data"
            | "profiles"
            | "default"
            | "guest profile"
            | "session storage"
            | "local storage"
            | "indexeddb"
            | "cookies"
            | "history"
            | "login data"
            | "web data"
            | "favicons"
            | "bookmarks"
            | "bookmarks.bak"
            | "local state"
            | "cookies.sqlite"
            | "places.sqlite"
            | "favicons.sqlite"
            | "formhistory.sqlite"
            | "logins.json"
            | "key4.db"
            | "sessionstore.jsonlz4"
            | "sessionstore-backups"
    ) || base
        .strip_prefix("profile ")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn chromium_profile(path: &Path) -> bool {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    matches!(name, "Default" | "Guest Profile")
        || name
            .strip_prefix("Profile ")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// Where an app keeps its files. An app from Flatpak or Snap has folders of
/// its own for that.
#[derive(Clone, Debug)]
struct Shelf {
    /// The name of such an app, or nothing for the account's own folders.
    app: String,
    /// What the app takes for the home folder.
    home: PathBuf,
    cache: PathBuf,
    config: PathBuf,
    data: PathBuf,
}

/// Which folder of a shelf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Home,
    Cache,
    Config,
    Data,
}

impl Shelf {
    fn folder(&self, place: In) -> &Path {
        match place {
            In::Home => &self.home,
            In::Cache => &self.cache,
            In::Config => &self.config,
            In::Data => &self.data,
        }
    }
}

struct Locations {
    /// The account's own folders first, then those of the apps from Flatpak
    /// and Snap.
    shelves: Vec<Shelf>,
    state: PathBuf,
    downloads: Option<PathBuf>,
    documents: Option<PathBuf>,
    /// Folders of the person that nothing may reach into.
    personal: Vec<PathBuf>,
    /// Desktop, Documents, Downloads, Music, Pictures and Videos.
    own: Vec<PathBuf>,
}

impl Locations {
    fn find() -> io::Result<Self> {
        let folders = Folders::find()?;
        let personal = |kind| folders.personal(kind);
        let downloads = personal("DOWNLOAD");
        let documents = personal("DOCUMENTS");
        let mut own: Vec<_> = ["DESKTOP", "MUSIC", "PICTURES", "VIDEOS"]
            .into_iter()
            .filter_map(personal)
            .chain(documents.clone())
            .collect();
        let others = ["PUBLICSHARE", "TEMPLATES"]
            .into_iter()
            .filter_map(personal);
        let personal = own.iter().cloned().chain(others).collect();
        own.extend(downloads.clone());
        let mut shelves = vec![Shelf {
            app: String::new(),
            cache: folders.cache,
            config: folders.config,
            data: folders.data,
            home: folders.home,
        }];
        shelves.extend(sandboxes(&shelves[0].home));
        Ok(Self {
            shelves,
            state: folders.state,
            downloads,
            documents,
            personal,
            own,
        })
    }

    /// The account's own folders.
    fn usual(&self) -> &Shelf {
        &self.shelves[0]
    }

    fn home(&self) -> &Path {
        &self.usual().home
    }

    /// Whether people keep their own files in this folder.
    fn own_folder(&self, folder: &Path) -> bool {
        self.own.iter().any(|own| underneath(folder, own))
    }
}

/// The folders of the apps from Flatpak and Snap.
fn sandboxes(home: &Path) -> Vec<Shelf> {
    let mut found = Vec::new();
    for (app, home) in folders_in(&home.join(".var/app")) {
        found.push(Shelf {
            app,
            cache: home.join("cache"),
            config: home.join("config"),
            data: home.join("data"),
            home,
        });
    }
    for (app, base) in folders_in(&home.join("snap")) {
        // `current` leads to the folder of the version in use.
        let current = fs::read_link(base.join("current"))
            .ok()
            .filter(|name| name.components().count() == 1)
            .map(|name| base.join(name));
        for home in [Some(base.join("common")), current].into_iter().flatten() {
            found.push(Shelf {
                app: app.clone(),
                cache: home.join(".cache"),
                config: home.join(".config"),
                data: home.join(".local/share"),
                home,
            });
        }
    }
    found
}

fn cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}

fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Whether a path is one that SpaceClarity works with, on a drive of this
/// computer.
pub(crate) fn local_volume(path: &Path) -> bool {
    regular_absolute(path) && drives::on_local_drive(path)
}

/// Whether a folder from Settings was deleted, or is on a drive that isn't
/// connected. There is nothing to clean in it then.
fn absent(folder: &Path) -> bool {
    regular_absolute(folder)
        && fs::symlink_metadata(folder).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// Whether a folder of this name is the same on other devices. What is deleted
/// there goes from every one of them.
fn synced_folder(name: &str) -> bool {
    const SERVICES: [&str; 8] = [
        "OneDrive",
        "Dropbox",
        "Nextcloud",
        "ownCloud",
        "MEGA",
        "pCloudDrive",
        "Insync",
        "Syncthing",
    ];
    SERVICES.iter().any(|service| {
        name.get(..service.len()).is_some_and(|start| {
            // Work accounts have their own, such as OneDrive - Contoso.
            start.eq_ignore_ascii_case(service)
                && matches!(name[service.len()..].chars().next(), None | Some(' '))
        })
    })
}

/// Whether a path is there, with no link in it.
fn trusted(path: &Path) -> bool {
    // Most of the known places aren't there, and that is quick to see.
    fs::symlink_metadata(path).is_ok_and(|meta| !is_link(&meta))
        && local_volume(path)
        && path
            .ancestors()
            .skip(1)
            .all(|p| fs::symlink_metadata(p).is_ok_and(|m| !is_link(&m)))
}

fn hold(path: &Path) -> Option<Vec<DirGuard>> {
    if !local_volume(path) {
        return None;
    }
    hold_directories(path).ok()
}

/// Read a folder, and discard what was seen if it became another one.
fn observe<T>(parent: &Path, read: impl FnOnce(fs::ReadDir) -> io::Result<T>) -> io::Result<T> {
    if !local_volume(parent) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let guards = hold_directories(parent)?;
    let observations = read(fs::read_dir(parent)?)?;
    revalidate_directories(&guards)?;
    Ok(observations)
}

/// The folders in `parent` that aren't links.
fn directories(parent: &Path, stop: &AtomicBool) -> Vec<PathBuf> {
    if cancelled(stop) || !fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir()) {
        return vec![];
    }
    observe(parent, |entries| {
        Ok(entries
            .take_while(|_| !cancelled(stop))
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect())
    })
    .unwrap_or_default()
}

/// The folders in `base` that aren't links, by name.
fn folders_in(base: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    let entries = fs::read_dir(base).ok().into_iter().flatten().flatten();
    entries.filter_map(|entry| {
        let folder = entry.file_type().ok()?.is_dir();
        let name = entry.file_name().into_string().ok()?;
        folder.then(|| (name, entry.path()))
    })
}

fn known(name: &str, names: &[&str]) -> bool {
    names.iter().any(|known| name.eq_ignore_ascii_case(known))
}

/// Whether two paths name the same place.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    a == b
}

/// Whether two paths name the same folder, or one that is inside the other.
pub(crate) fn overlap(a: &Path, b: &Path) -> bool {
    underneath(a, b) || underneath(b, a)
}

pub(crate) fn underneath(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// Desktop, Documents, Downloads, Music, Pictures and Videos, on local drives.
pub(crate) fn personal_folders() -> Vec<PathBuf> {
    let own = Locations::find().map(|loc| loc.own).unwrap_or_default();
    own.into_iter().filter(|path| trusted(path)).collect()
}

/// Whether a folder of this name at the top of the system drive belongs to
/// Linux itself.
pub(crate) fn system_folder(name: &str) -> bool {
    const KNOWN: [&str; 24] = [
        "bin",
        "boot",
        "dev",
        "efi",
        "etc",
        "gnu",
        "lib",
        "lib32",
        "lib64",
        "libx32",
        "lost+found",
        "nix",
        "ostree",
        "proc",
        "root",
        "run",
        "sbin",
        "snap",
        "sys",
        "sysroot",
        "tmp",
        "usr",
        "var",
        "@",
    ];
    KNOWN.contains(&name)
}

/// Whether this folder is a whole drive, or belongs to Linux itself.
pub(crate) fn part_of_system(path: &Path) -> bool {
    let mut names = path.components().skip(1).map(|part| part.as_os_str());
    let Some(top) = names.next() else {
        return true;
    };
    let home = names.next().is_some();
    match top.to_str() {
        // The home folders are in there on some systems.
        Some("var") => !(path.starts_with("/var/home") && path.components().count() > 3),
        Some("home") => !home,
        // Drives that were plugged in are mounted there on some systems.
        Some("run") => !path.starts_with("/run/media") || path.components().count() < 5,
        Some(top) => system_folder(top),
        None => false,
    }
}

/// Files that install a program.
fn installer(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let arch = [".pkg.tar.zst", ".pkg.tar.xz", ".pkg.tar.gz"];
    arch.iter().any(|end| name.ends_with(end))
        || name.rsplit_once('.').is_some_and(|(start, kind)| {
            !start.is_empty()
                && matches!(
                    kind,
                    "deb"
                        | "rpm"
                        | "run"
                        | "bundle"
                        | "flatpak"
                        | "flatpakref"
                        | "snap"
                        | "exe"
                        | "msi"
                )
        })
}

fn age_ok(time: SystemTime, now: SystemTime, days: u64) -> bool {
    now.duration_since(time)
        .ok()
        .is_some_and(|d| d >= Duration::from_secs(days * DAY))
}

struct Catalogue<'a> {
    rules: Vec<Rule>,
    seen: HashSet<PathBuf>,
    loc: &'a Locations,
    stop: &'a AtomicBool,
    now: SystemTime,
}

impl Catalogue<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        group: &str,
        label: &str,
        detail: &str,
        path: PathBuf,
        action: Action,
        default_selected: bool,
        min_age_days: u64,
        min_bytes: u64,
    ) -> Option<&mut Rule> {
        // People can have their folders anywhere. Exclude both a personal
        // folder and any apparent cache that has one in it, such as a
        // Downloads folder inside ~/.cache.
        let protected = self
            .loc
            .personal
            .iter()
            .chain(self.loc.downloads.iter().filter(|_| !action.is_download()));
        if cancelled(self.stop)
            || !trusted(&path)
            || (protected.into_iter().any(|p| overlap(p, &path))
                && !(group == PROJECTS && projects::authorised_project_location(self.loc, &path)))
            || !self.seen.insert(path.clone())
        {
            return None;
        }
        let id = format!("{group}/{}", path.to_string_lossy());
        self.rules.push(Rule {
            id,
            group: group.into(),
            label: label.into(),
            detail: detail.into(),
            running: false,
            path,
            action,
            default_selected,
            min_age_days,
            min_bytes,
            reach: Default::default(),
        });
        self.rules.last_mut()
    }

    fn cache(&mut self, group: &str, label: &str, path: PathBuf) {
        self.add(group, label, REBUILT, path, Action::Cache, true, 0, 0);
    }

    // Preserve read-only files in package archives, offline data and locations
    // inferred from directory layout, even if the writable files are disposable.
    fn ordinary_app_cache(&mut self, label: &str, path: PathBuf) {
        self.add(
            "Applications",
            label,
            REBUILT,
            path,
            Action::Tree,
            true,
            0,
            0,
        );
    }

    fn web_cache(&mut self, group: &str, label: &str, root: &Path) {
        if cancelled(self.stop) || !trusted(root) {
            return;
        }
        for leaf in CACHE_NAMES.into_iter().chain(GRAPHICS_NAMES) {
            self.cache(group, label, root.join(leaf));
        }
        self.cache(group, label, root.join("Shared Dictionary/cache"));
    }

    /// `busy` are folders that somebody works in, wherever they are.
    fn routine(&mut self, busy: &[PathBuf]) {
        self.temporary(Path::new("/tmp"), 1, busy);
        self.temporary(Path::new("/var/tmp"), 30, busy);
        let thumbnails = self.loc.usual().cache.join("thumbnails");
        self.add(
            TEMPORARY,
            "Thumbnails",
            "Small pictures of your files. Your file manager makes them again.",
            thumbnails,
            Action::Cache,
            true,
            0,
            0,
        );
        self.browsers();
        self.apps();
        self.crash_reports();
    }

    /// The account's own files in a folder that everybody uses. Sockets and
    /// locks aren't ordinary files, and the names of what the system and
    /// running programs need are left out.
    fn temporary(&mut self, folder: &Path, days: u64, busy: &[PathBuf]) {
        let me = crate::Core::platform::owner::own_account();
        let own = observe(folder, |entries| {
            let mut own = Vec::new();
            for entry in entries.take_while(|_| !cancelled(self.stop)) {
                let entry = entry?;
                let path = entry.path();
                let look = files::look_at(&path)?;
                let name = entry.file_name();
                let used = name.to_str().is_none_or(temporary_in_use)
                    || busy.iter().any(|other| overlap(other, &path));
                let kind = look.kind();
                if look.owner() == me
                    && !used
                    && matches!(kind, files::Kind::File | files::Kind::Folder)
                {
                    own.push(path);
                }
            }
            Ok(own)
        });
        let Ok(mut own) = own else {
            return;
        };
        if own.is_empty() {
            return;
        }
        own.sort();
        let detail = if days == 1 {
            "Files last changed at least one day ago."
        } else {
            "Files last changed at least 30 days ago."
        };
        let rule = self.add(
            TEMPORARY,
            "User temporary files",
            detail,
            folder.to_owned(),
            Action::Tree,
            true,
            days,
            0,
        );
        if let Some(rule) = rule {
            rule.reach.files = own;
        }
    }

    fn crash_reports(&mut self) {
        let loc = self.loc;
        for shelf in &loc.shelves {
            for (label, place, path) in programs::CRASHES {
                self.add(
                    "Crash reports",
                    label,
                    "Diagnostic files saved after a crash.",
                    shelf.folder(place).join(path),
                    Action::Tree,
                    true,
                    0,
                    0,
                );
            }
        }
    }

    fn shaders(&mut self) {
        let loc = self.loc;
        for shelf in &loc.shelves {
            for (label, place, path) in [
                ("Mesa", In::Cache, "mesa_shader_cache"),
                ("Mesa", In::Cache, "mesa_shader_cache_db"),
                ("Mesa", In::Cache, "mesa_shader_cache_sf"),
                ("Mesa", In::Cache, "radv_builtin_shaders"),
                ("NVIDIA", In::Cache, "nvidia/GLCache"),
                ("NVIDIA", In::Home, ".nv/GLCache"),
                ("NVIDIA", In::Home, ".nv/ComputeCache"),
                ("AMD", In::Cache, "AMD/VkCache"),
                ("AMD", In::Cache, "AMD/GLCache"),
                ("Intel", In::Cache, "neo_compiler_cache"),
                ("Qt", In::Cache, "qtshadercache-x86_64-little_endian-lp64"),
            ] {
                self.add(
                    "Shader caches",
                    label,
                    "Compiled graphics data. Games may briefly stutter while rebuilding it.",
                    shelf.folder(place).join(path),
                    Action::Cache,
                    true,
                    0,
                    0,
                );
            }
        }
    }

    fn trash(&mut self) {
        self.rules.push(Rule {
            id: "trash".into(),
            group: "Trash".into(),
            label: "Trash".into(),
            detail: "Only checked items will be permanently deleted.".into(),
            path: PathBuf::new(),
            action: Action::Trash,
            running: false,
            default_selected: false,
            min_age_days: 0,
            min_bytes: 0,
            reach: Default::default(),
        });
    }

    fn downloads(&mut self) {
        let loc = self.loc;
        let Some(root) = &loc.downloads else {
            return;
        };
        if !trusted(root) || root.parent().is_none() {
            return;
        }
        // The Downloads folder of somebody could be their desktop, their whole
        // home folder, or a part of the system.
        let usual = loc.usual();
        if loc.personal.iter().any(|p| overlap(p, root))
            || [&usual.cache, &usual.config, &usual.data]
                .into_iter()
                .any(|p| overlap(root, p))
            || underneath(&usual.home, root)
            || part_of_system(root)
        {
            return;
        }
        for file in look::downloads(root, self.now, self.stop) {
            let name = file.path.file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            let days = file.days;
            let (group, detail, action, age, least) = if file.installer {
                (
                    "Old installers",
                    format!("Added or changed {days} days ago."),
                    Action::Installer,
                    INSTALLER_DAYS,
                    0,
                )
            } else {
                (
                    "Large downloads",
                    format!("Untouched for {days} days."),
                    Action::LargeDownload,
                    DOWNLOAD_DAYS,
                    LARGE_DOWNLOAD,
                )
            };
            self.add(group, &name, &detail, file.path, action, false, age, least);
        }
    }
}

/// What the system or a running program keeps in the folder for temporary
/// files. Most of it begins with a dot, such as the locks of a display.
fn temporary_in_use(name: &str) -> bool {
    const STARTS: [&str; 10] = [
        ".",
        "systemd-private-",
        "snap-private-tmp",
        "snap.",
        "ssh-",
        "tmux-",
        "pulse-",
        "dbus-",
        "gpg-",
        "flatpak-",
    ];
    STARTS.iter().any(|start| name.starts_with(start))
}

pub fn discover_scoped(stop: &AtomicBool, weekly: bool, scope: &ScanScope) -> Vec<Rule> {
    discover(stop, weekly, scope)
        .map(|found| found.rules)
        .unwrap_or_default()
}

/// The locations a scan can check.
pub struct Discovered {
    pub rules: Vec<Rule>,
    /// The categories for which not every folder from Settings, or not every
    /// project, could be searched.
    pub gaps: Vec<&'static str>,
}

/// None means that the account's folders couldn't be found.
pub fn discover_for_scan(stop: &AtomicBool, weekly: bool, scope: &ScanScope) -> Option<Discovered> {
    discover(stop, weekly, scope)
}

fn discover(stop: &AtomicBool, weekly: bool, scope: &ScanScope) -> Option<Discovered> {
    let loc = Locations::find().ok()?;
    let mut c = Catalogue {
        rules: Vec::new(),
        seen: HashSet::new(),
        loc: &loc,
        stop,
        now: SystemTime::now(),
    };
    let mut gaps = Vec::new();
    if !weekly {
        // Fixed places of the system come first. A folder that somebody moved
        // must never turn them into ordinary caches.
        c.system();
        c.old_system_files();
        c.old_runtimes(old::SYSTEM);
        c.old_runtimes(old::USER);
    }
    let busy: Vec<_> = projects::workspaces(&scope.projects)
        .chain(custom::places(&scope.rules))
        .collect();
    c.routine(&busy);
    if weekly {
        c.rules.retain(Rule::auto_selectable);
    } else {
        c.developer_caches();
        c.docker();
        if !c.project_build_files(&scope.projects, &scope.left_out()) {
            gaps.push(PROJECTS);
        }
        // ComfyUI is often unpacked at the top of a drive.
        let places: Vec<_> = crate::Core::platform::drives()
            .into_iter()
            .chain(projects::workspaces(&scope.projects))
            .collect();
        c.ai_models(&places, &|name| std::env::var_os(name).map(PathBuf::from));
        if !c.custom_rules(&scope.rules) {
            gaps.push(CUSTOM);
        }
        let running = crate::Core::platform::processes::running();
        let names = running.into_iter().map(|process| process.name).collect();
        programs::mark_running(&mut c.rules, &names);
        c.shaders();
        c.trash();
        c.downloads();
        c.steam();
        if let Some(installed) = leftovers::Installed::find(&loc, stop) {
            c.leftovers(&installed);
        }
    }
    let mut rules = c.rules;
    leave_out(&mut rules, scope.left_out().folders());
    Some(Discovered { rules, gaps })
}

/// What the part with the rights of an administrator may clean.
pub(crate) fn system_places(stop: &AtomicBool) -> Vec<Rule> {
    let loc = Locations {
        shelves: vec![Shelf {
            app: String::new(),
            home: "/nonexistent".into(),
            cache: "/nonexistent/.cache".into(),
            config: "/nonexistent/.config".into(),
            data: "/nonexistent/.local/share".into(),
        }],
        state: "/nonexistent/.local/state".into(),
        downloads: None,
        documents: None,
        personal: Vec::new(),
        own: Vec::new(),
    };
    let mut c = Catalogue {
        rules: Vec::new(),
        seen: HashSet::new(),
        loc: &loc,
        stop,
        now: SystemTime::now(),
    };
    c.system();
    c.old_system_files();
    c.old_runtimes(old::SYSTEM);
    c.rules
}

#[cfg(test)]
mod catalogue_fixtures {
    use super::*;

    pub(super) struct Fixture(pub(super) PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn fixture() -> (Fixture, Locations) {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = crate::Core::tests_folder().join(format!(
            "spaceclarity-catalogue-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let loc = Locations {
            shelves: vec![Shelf {
                app: String::new(),
                home: root.clone(),
                cache: root.join(".cache"),
                config: root.join(".config"),
                data: root.join(".local/share"),
            }],
            state: root.join(".local/state"),
            downloads: Some(root.join("Downloads")),
            documents: Some(root.join("Documents")),
            personal: vec![root.join("Documents")],
            own: vec![root.join("Documents"), root.join("Downloads")],
        };
        (Fixture(root), loc)
    }

    pub(super) fn catalogue<'a>(loc: &'a Locations, stop: &'a AtomicBool) -> Catalogue<'a> {
        Catalogue {
            rules: vec![],
            seen: HashSet::new(),
            loc,
            stop,
            now: SystemTime::now(),
        }
    }

    /// Write something that Linux could start, as far as its beginning goes.
    pub(super) fn program(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x03\0>\0").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Make a file or folder and everything in it look as if nobody had
    /// changed or read it for some days.
    pub(super) fn age(path: &Path, days: u64) {
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                age(&entry.unwrap().path(), days);
            }
        }
        let then = SystemTime::now() - Duration::from_secs(days * DAY + DAY / 2);
        let times = fs::FileTimes::new().set_modified(then).set_accessed(then);
        fs::File::open(path).unwrap().set_times(times).unwrap();
    }
}

#[cfg(test)]
mod tests;
