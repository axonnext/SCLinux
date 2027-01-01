//! Read-only attribution. No paths or classifications here can become cleanup actions.
use crate::Core::{
    apps::{self, Removal},
    catalog::{local_volume, steam},
    platform::{desktop::Folders, files, real_path},
    spacemap::{
        self, DirGuard, Entry, Frame, Inside,
        walk::{self, Begin, Folder, Opened, Parts, Survey},
    },
    threads::{self, Lanes},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

const MAX_ROOTS: usize = 4096;
const MAX_DISCOVERY: usize = 32_768;
const MAX_ENTRIES: usize = 1_000_000;
const MAX_PARTS: usize = 16_384;
const MAX_DEPTH: usize = 64;
const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024;
const SHARED: &str = "Shared components";

/// Folders that are counted for themselves, or aren't from apps.
const ELSEWHERE: [&str; 8] = [
    "cache",
    "config",
    "flatpak",
    "local",
    "recently-used",
    "snap",
    "Trash",
    "var",
];
/// Makers with a folder for all their apps.
const MAKERS: [&str; 6] = [
    "BraveSoftware",
    "Google",
    "JetBrains",
    "mozilla",
    "net.imput",
    "yandex",
];
/// What the desktop and its libraries keep for every app.
const COMMON: [&str; 54] = [
    "akonadi",
    "applications",
    "at-spi",
    "autostart",
    "backgrounds",
    "baloo",
    "color",
    "color-schemes",
    "containers",
    "dbus",
    "dbus-1",
    "dconf",
    "desktop-directories",
    "enchant",
    "event-sound-cache",
    "evolution",
    "fontconfig",
    "fonts",
    "glib-2.0",
    "gnupg",
    "goa-1.0",
    "gstreamer-1.0",
    "gvfs",
    "gvfs-metadata",
    "ibus",
    "icc",
    "icons",
    "keyrings",
    "kscreen",
    "kwalletd",
    "libvirt",
    "mesa_shader_cache",
    "mesa_shader_cache_db",
    "mesa_shader_cache_sf",
    "mime",
    "nv",
    "nvidia",
    "pipewire",
    "pki",
    "pulse",
    "qt5ct",
    "qt6ct",
    "radv_builtin_shaders",
    "sounds",
    "ssh",
    "systemd",
    "themes",
    "thumbnails",
    "tracker",
    "tracker3",
    "webkitgtk",
    "wireplumber",
    "xdg-desktop-portal",
    "xorg",
];
const COMMON_STARTS: [&str; 5] = ["gtk-", "ibus-", "qtshadercache", "gnome-", "plasma"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Kind {
    Essential,
    Workshop,
    User,
    Shared,
    Cache,
    Logs,
    Unknown,
}
use Kind::*;

#[derive(Debug)]
pub(crate) struct Part {
    pub kind: Kind,
    pub folder: PathBuf,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug)]
pub(crate) struct Profile {
    pub name: String,
    pub bytes: u64,
    pub files: u64,
    pub parts: Vec<Part>,
    /// None for a folder that no installed app was found for.
    pub removal: Option<Uninstall>,
}

/// How an app is taken off, and what its folders can be called.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Uninstall {
    pub how: Removal,
    pub names: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Inventory {
    pub apps: Vec<Profile>,
    pub skipped: usize,
    pub issues: Vec<Issue>,
    pub limited: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Issue {
    pub path: String,
    pub app: String,
    pub reason: &'static str,
    pub os_error: Option<i32>,
}

const MAX_ISSUES: usize = 4096;
const MAX_ISSUE_BYTES: usize = 16 * 1024 * 1024;
const DEPTH_LIMIT: &str = "The folder depth limit was reached.";
const LENGTH_LIMIT: &str = "The path exceeds the scan length limit.";
const MANIFEST: &str = "The Steam manifest was invalid or could not be read.";

// Scan-wide diagnostics never participate in the selection or cleanup model.
// Keep the true count even if the list runs out of display space.
#[derive(Debug, Clone, Default)]
struct Issues {
    total: usize,
    rows: Vec<Issue>,
    bytes: usize,
}
impl Issues {
    fn add(&mut self, path: &Path, app: &str, reason: &'static str, os_error: Option<i32>) {
        self.total += 1;
        if self.rows.len() >= MAX_ISSUES || self.bytes >= MAX_ISSUE_BYTES {
            return;
        }
        let path = spacemap::safe_display(&path.to_string_lossy());
        let app = if title(app) {
            spacemap::safe_display(app)
        } else {
            String::new()
        };
        let bytes = path.len() + app.len();
        if bytes > MAX_ISSUE_BYTES - self.bytes {
            return;
        }
        self.bytes += bytes;
        self.rows.push(Issue {
            path,
            app,
            reason,
            os_error,
        });
    }
    /// Add what another thread noted.
    fn append(&mut self, more: Issues) {
        self.total += more.total - more.rows.len();
        for issue in more.rows {
            self.total += 1;
            let bytes = issue.path.len() + issue.app.len();
            if self.rows.len() < MAX_ISSUES && self.bytes + bytes <= MAX_ISSUE_BYTES {
                self.bytes += bytes;
                self.rows.push(issue);
            }
        }
    }
    fn error(&mut self, path: &Path, app: &str, e: &io::Error) {
        self.add(path, app, spacemap::inventory_error(e), e.raw_os_error());
    }
    fn listing(&mut self, path: &Path, app: &str, e: &io::Error) {
        let reason = match spacemap::inventory_error(e) {
            "The entry could not be read."
            | "This is a link or a special folder that can’t be scanned safely." => {
                "The directory listing could not be completed."
            }
            other => other,
        };
        self.add(path, app, reason, e.raw_os_error());
    }
}

fn check(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn acceptable(path: &Path) -> bool {
    path.parent().is_some()
        && path.as_os_str().len() <= 2048
        && path.components().count() <= MAX_DEPTH
        && local_volume(path)
}

fn title(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 240 && !name.chars().any(char::is_control)
}

fn alias(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Folder,
    Installed,
    Known,
    Game,
}

struct Root {
    path: PathBuf,
    name: String,
    kind: Kind,
    source: Source,
}

struct Plan<'a> {
    stop: &'a AtomicBool,
    roots: BTreeMap<PathBuf, Root>,
    aliases: HashMap<String, String>,
    /// Games and apps that something can take off, by their names.
    removals: HashMap<String, Uninstall>,
    /// Programs whose files a package manager has counted: the name, the
    /// folder, the size and the number of files.
    known: Vec<(String, Kind, PathBuf, u64, u64)>,
    remaining: usize,
    /// Manifests are read on several threads, which share this allowance.
    manifest_bytes: AtomicU64,
    manifests_limited: AtomicBool,
    issues: Issues,
    limited: bool,
}
impl<'a> Plan<'a> {
    fn new(stop: &'a AtomicBool) -> Self {
        Self {
            stop,
            roots: BTreeMap::new(),
            aliases: HashMap::new(),
            removals: HashMap::new(),
            known: Vec::new(),
            remaining: MAX_DISCOVERY,
            manifest_bytes: AtomicU64::new(MAX_MANIFEST_BYTES),
            manifests_limited: AtomicBool::new(false),
            issues: Issues::default(),
            limited: false,
        }
    }

    fn budget(&mut self) -> io::Result<bool> {
        check(self.stop)?;
        if self.remaining == 0 {
            self.limited = true;
            return Ok(false);
        }
        self.remaining -= 1;
        Ok(true)
    }

    fn insert(&mut self, path: PathBuf, name: &str, kind: Kind, source: Source) {
        if !title(name) || !acceptable(&path) {
            let reason = if !title(name) {
                "The app name was missing or invalid."
            } else if path.as_os_str().len() > 2048 {
                LENGTH_LIMIT
            } else if path.components().count() > MAX_DEPTH {
                DEPTH_LIMIT
            } else {
                "The path is outside the local scan scope."
            };
            self.issues.add(&path, name, reason, None);
            return;
        }
        if let Some(current) = self.roots.get_mut(&path) {
            if current.source > source {
                return;
            }
            if current.source == source {
                if !current.name.eq_ignore_ascii_case(name) {
                    current.name = SHARED.into();
                    current.kind = Shared;
                }
                return;
            }
        } else if self.roots.len() >= MAX_ROOTS {
            self.limited = true;
            return;
        }
        self.roots.insert(
            path.clone(),
            Root {
                path,
                name: name.into(),
                kind,
                source,
            },
        );
    }

    fn remember(&mut self, name: &str, folder: &str) {
        if !title(name) || !title(folder) {
            return;
        }
        for value in [name, folder] {
            let k = alias(value);
            if k.len() >= 3 {
                self.aliases
                    .entry(k)
                    .and_modify(|known| {
                        if !known.eq_ignore_ascii_case(name) {
                            known.clear();
                        }
                    })
                    .or_insert_with(|| name.to_string());
            }
        }
    }

    fn children(&mut self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.discover_entries(path, false)
    }

    fn discover_entries(&mut self, path: &Path, manifests: bool) -> io::Result<Vec<PathBuf>> {
        if !self.budget()? || !acceptable(path) {
            return Ok(vec![]);
        }
        let guards = match spacemap::hold_directories(path) {
            Ok(guards) => guards,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.issues.error(path, "", &e);
                }
                return Ok(vec![]);
            }
        };
        let mut dir = match Frame::open(path) {
            Ok(dir) => dir,
            Err(e) => {
                self.issues.error(path, "", &e);
                return Ok(vec![]);
            }
        };
        let mut items = Vec::new();
        while self.budget()? {
            match dir.next_inventory(|p, r, code| self.issues.add(p, "", r, code)) {
                Ok(Some(Entry::Directory(p, _))) if !manifests => items.push(p),
                Ok(Some(Entry::File(file)))
                    if manifests && file.path.extension().is_some_and(|end| end == "acf") =>
                {
                    items.push(file.path)
                }
                Ok(Some(_)) => (),
                Ok(None) => break,
                Err(e) => {
                    self.issues.listing(path, "", &e);
                    break;
                }
            }
        }
        spacemap::revalidate_directories(&guards)?;
        Ok(items)
    }

    /// Add the folders in this one, each for the app that it has the name of.
    /// `hidden` ones begin with a dot, which isn't part of the name.
    fn folders(&mut self, parent: &Path, default: Kind, hidden: bool) -> io::Result<()> {
        for path in self.children(parent)? {
            check(self.stop)?;
            let Some(leaf) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let name = leaf.strip_prefix('.');
            let Some(name) = (if hidden { name } else { Some(leaf) }) else {
                continue;
            };
            let is = |list: &[&str]| list.iter().any(|other| name.eq_ignore_ascii_case(other));
            if is(&ELSEWHERE) {
                continue;
            }
            // The apps of some makers have their folders in a shared one.
            if is(&MAKERS) {
                self.maker(&path, name, default)?;
                continue;
            }
            self.folder(path.clone(), name, default);
        }
        Ok(())
    }

    fn maker(&mut self, folder: &Path, maker: &str, default: Kind) -> io::Result<()> {
        for path in self.children(folder)? {
            check(self.stop)?;
            if let Some(leaf) = path.file_name().and_then(|s| s.to_str()) {
                let leaf = leaf.to_owned();
                self.folder(path, &leaf, default);
            }
        }
        // What is left belongs to none of them.
        let name = if default == Cache { maker } else { SHARED };
        self.insert(folder.to_owned(), name, Shared, Source::Folder);
        Ok(())
    }

    fn folder(&mut self, path: PathBuf, leaf: &str, default: Kind) {
        let is = |list: &[&str]| list.iter().any(|other| leaf.eq_ignore_ascii_case(other));
        let starts = COMMON_STARTS.iter().any(|start| leaf.starts_with(start));
        let (name, kind) = if is(&COMMON) || starts {
            (SHARED, Shared)
        } else {
            let known = self.aliases.get(&alias(leaf));
            let known = known.filter(|name| !name.is_empty());
            let kind = if known.is_none() && default == User {
                Unknown
            } else {
                default
            };
            (known.map_or(leaf, String::as_str), kind)
        };
        let name = name.to_owned();
        self.insert(path, &name, kind, Source::Folder);
    }

    /// Add everything that is in the menu of the desktop.
    fn menu(&mut self, all: &apps::Installed, folders: &Folders) {
        for app in &all.apps {
            for name in &app.names {
                self.remember(&app.name, name);
            }
            if let Some(how) = &app.removal {
                let removal = Uninstall {
                    how: how.clone(),
                    names: app.names.clone(),
                };
                // Two with the same name can't be told apart.
                self.removals
                    .entry(app.name.to_lowercase())
                    .or_insert(removal);
            }
            match app.known {
                Some((bytes, files)) => {
                    let folder = app.folder.clone();
                    self.known
                        .push((app.name.clone(), Essential, folder, bytes, files));
                }
                // A program that lies in the home folder itself has no other.
                None if app.folder.is_dir() && app.folder != folders.home => {
                    self.insert(app.folder.clone(), &app.name, Essential, Source::Installed);
                }
                None => (),
            }
        }
    }

    /// What Snap apps have in common, such as the base of each of them.
    fn snaps(&mut self, all: &apps::Installed) {
        let place = Path::new("/var/lib/snapd/snaps");
        let app = |name: &str| {
            let snap = Removal::Snap(name.to_owned());
            all.apps
                .iter()
                .any(|app| app.removal.as_ref() == Some(&snap))
        };
        let (bytes, files) = apps::snap_sizes(place, |name| !app(name));
        if files != 0 {
            self.known
                .push((SHARED.into(), Shared, place.to_owned(), bytes, files));
        }
    }

    /// The folders that programs make for an account.
    fn account(&mut self, folders: &Folders) -> io::Result<()> {
        let own = |folder: &PathBuf| {
            let home = &folders.home;
            folder != home && !home.starts_with(folder)
        };
        for (folder, kind) in [
            (&folders.cache, Cache),
            (&folders.config, User),
            (&folders.data, User),
            (&folders.state, User),
        ] {
            if own(folder) {
                self.folders(folder, kind, false)?;
            }
        }
        self.folders(&folders.home.join(".var/app"), User, false)?;
        self.folders(&folders.home.join("snap"), User, false)?;
        self.folders(&folders.home, User, true)?;
        for (folder, name) in [
            (folders.data.join("flatpak"), SHARED),
            ("/var/lib/flatpak".into(), SHARED),
        ] {
            if folder.is_dir() {
                self.insert(folder, name, Shared, Source::Folder);
            }
        }
        // What was unpacked there and has no entry in the menu.
        for path in self.children(Path::new("/opt"))? {
            let counted = |other: &Path| other.starts_with(&path) || path.starts_with(other);
            let known = self.known.iter().any(|(_, _, folder, ..)| counted(folder))
                || self.roots.keys().any(|folder| counted(folder));
            if let Some(leaf) = path.file_name().and_then(|s| s.to_str())
                && !known
            {
                let leaf = leaf.to_owned();
                self.folder(path, &leaf, Essential);
            }
        }
        Ok(())
    }

    // Only read bounded, regular manifests. A library path never grants permission
    // to open a network share, to follow a link, or to run an uninstall command.
    fn document(&self, path: &Path) -> io::Result<Option<steam::Value>> {
        if !acceptable(path) || self.stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let guards = spacemap::hold_directories(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        let flags = libc::O_RDONLY | libc::O_NONBLOCK;
        let file = fs::File::from(files::open(path, flags)?);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Ok(None);
        }
        let size = meta.len();
        if size > 4 * 1024 * 1024
            || self
                .manifest_bytes
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    left.checked_sub(size)
                })
                .is_err()
        {
            self.manifests_limited.store(true, Ordering::Relaxed);
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(size + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != size {
            return Ok(None);
        }
        spacemap::revalidate_directories(&guards)?;
        Ok(steam::parse(&bytes))
    }

    fn steam(&mut self, base: &Path) -> io::Result<()> {
        if !acceptable(base) || !self.budget()? {
            return Ok(());
        }
        let mut libraries = BTreeSet::from([base.to_owned()]);
        if let Ok(Some(doc)) = self.document(&base.join("steamapps/libraryfolders.vdf"))
            && let Some(rows) = doc.get("libraryfolders").and_then(steam::Value::object)
        {
            for (number, entry) in rows {
                if !self.budget()? {
                    break;
                }
                if number.parse::<u32>().is_err() {
                    continue;
                }
                if let Some(s) = entry.field("path").or_else(|| entry.string()) {
                    let path = Path::new(s);
                    if acceptable(&path.join("steamapps")) {
                        // A library is often listed through a link.
                        libraries.insert(real_path(path));
                    }
                }
            }
        }
        let mut games = HashMap::new();
        for library in &libraries {
            check(self.stop)?;
            let apps = library.join("steamapps");
            let mut manifests = Vec::new();
            for file in self.discover_entries(&apps, true)? {
                if !self.budget()? {
                    break;
                }
                let Some(id) = file
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_prefix("appmanifest_"))
                    .and_then(|s| s.strip_suffix(".acf"))
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|id| *id > 0)
                else {
                    continue;
                };
                manifests.push((id, file));
            }
            let mut lanes = Lanes::default();
            let lane = lanes.drive(&apps);
            let documents = threads::map_lanes(
                lanes.media,
                manifests.len(),
                |_| lane,
                |i| self.document(&manifests[i].1),
            );
            for ((id, file), document) in manifests.into_iter().zip(documents) {
                let doc = match document {
                    Ok(Some(doc)) => doc,
                    Ok(None) => {
                        self.issues.add(&file, "Steam", MANIFEST, None);
                        continue;
                    }
                    Err(e) => {
                        self.issues.error(&file, "Steam", &e);
                        continue;
                    }
                };
                let Some(data) = doc.get("AppState") else {
                    continue;
                };
                let (Some(name), Some(dir)) = (data.field("name"), data.field("installdir")) else {
                    continue;
                };
                if data.field("appid").and_then(|s| s.parse::<u32>().ok()) != Some(id)
                    || !title(name)
                    || !steam::safe_name(dir)
                {
                    continue;
                }
                self.remember(name, dir);
                games.insert(id.to_string(), name.to_owned());
                // Proton and the runtimes are there for all games.
                let shared = id == 228980 || steam::for_games(name, dir);
                if !shared {
                    self.removals
                        .entry(name.to_lowercase())
                        .or_insert_with(|| Uninstall {
                            how: Removal::Game(id, file.clone()),
                            names: vec![name.to_owned(), dir.to_owned()],
                        });
                }
                self.insert(
                    apps.join("common").join(dir),
                    name,
                    if shared { Shared } else { Essential },
                    Source::Game,
                );
            }
        }
        self.limited |= self.manifests_limited.load(Ordering::Relaxed);
        for lib in &libraries {
            for (sub, kind) in [
                ("workshop/content", Workshop),
                ("shadercache", Cache),
                ("compatdata", User),
            ] {
                self.game_data(&lib.join("steamapps").join(sub), kind, &games)?;
            }
        }
        for account in self.children(&base.join("userdata"))? {
            if account
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.parse::<u64>().is_ok())
            {
                self.game_data(&account, User, &games)?;
            }
        }
        Ok(())
    }

    /// What was found for uninstalling the app with this name.
    fn removal(&self, name: &str) -> Option<Uninstall> {
        let found = (name != SHARED).then(|| self.removals.get(&name.to_lowercase()));
        found.flatten().cloned()
    }

    fn game_data(
        &mut self,
        parent: &Path,
        kind: Kind,
        games: &HashMap<String, String>,
    ) -> io::Result<()> {
        for folder in self.children(parent)? {
            check(self.stop)?;
            if let Some(id) = folder.file_name().and_then(|s| s.to_str())
                && let Some(name) = games.get(id)
            {
                self.insert(folder, name, kind, Source::Game);
            }
        }
        Ok(())
    }
}

fn classify(parent: Kind, path: &Path, directory: bool) -> Kind {
    if parent == Workshop || parent == Cache || parent == Logs {
        return parent;
    }
    if !directory {
        return if path
            .extension()
            .is_some_and(|end| end.eq_ignore_ascii_case("log"))
        {
            Logs
        } else {
            parent
        };
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return parent;
    };
    match name.to_ascii_lowercase().as_str() {
        "cache" | ".cache" | "caches" | "cache_data" | "code cache" | "gpucache"
        | "shadercache" | "shader cache" | "dawncache" | "webcache" | "htmlcache"
        | "localcache" | "cachestorage" | "cache2" => Cache,
        "log" | "logs" | "crash reports" | "crashdumps" | "crashpad" => Logs,
        "profiles" | "user data" | "saves" | "saved games" | "userdata" => User,
        "redist" | "_commonredist" | "shared" => Shared,
        _ => parent,
    }
}

/// What a folder counts as.
struct Spot {
    kind: Kind,
    /// The folder that gave it this kind.
    category: Arc<Path>,
    depth: usize,
}

/// What one folder holds. Files are matched with the other folders later.
struct Counted {
    kind: Kind,
    category: Arc<Path>,
    /// Log files count for the folder they are in.
    folder: Arc<Path>,
    /// Identity, size and whether it is a log.
    files: Vec<((u64, u64), u64, bool)>,
    issues: Issues,
}

impl Counted {
    fn new(path: &Path, kind: Kind, category: Arc<Path>) -> Self {
        Self {
            kind,
            folder: if *category == *path {
                category.clone()
            } else {
                path.into()
            },
            category,
            files: Vec::new(),
            issues: Issues::default(),
        }
    }
}

/// Reads the folders of every app.
struct Meter<'a> {
    plan: &'a Plan<'a>,
    roots: &'a [&'a Root],
    limit: usize,
    entries: AtomicUsize,
    limited: AtomicBool,
}

impl Meter<'_> {
    fn full(&self) -> bool {
        let full = self.entries.load(Ordering::Relaxed) >= self.limit;
        if full {
            self.limited.store(true, Ordering::Relaxed);
        }
        full
    }
}

impl Survey for Meter<'_> {
    /// The app, and the folders that lead to it.
    type Tree = (usize, Vec<DirGuard>);
    type Place = Spot;
    type Found = Counted;
    type Output = io::Result<Vec<Counted>>;

    fn begin(&self, index: usize) -> Begin<Self> {
        let root = self.roots[index];
        if self.full() {
            return Begin::Done(Ok(Vec::new()));
        }
        let category: Arc<Path> = root.path.as_path().into();
        let mut found = Counted::new(&root.path, root.kind, category.clone());
        let opened = spacemap::hold_directories(&root.path).and_then(|guards| {
            let frame = Frame::open(&root.path);
            // A folder that disappears after its parents were opened is
            // reported. One that was never there isn't.
            frame
                .map(|frame| (guards, frame))
                .inspect_err(|e| found.issues.error(&root.path, &root.name, e))
        });
        match opened {
            Ok((guards, frame)) => Begin::Walk {
                tree: (index, guards),
                root: frame,
                place: Spot {
                    kind: root.kind,
                    category,
                    depth: 1,
                },
                found,
            },
            Err(e) => {
                if found.issues.total == 0 && e.kind() != io::ErrorKind::NotFound {
                    found.issues.error(&root.path, &root.name, &e);
                }
                Begin::Done(Ok(vec![found]))
            }
        }
    }

    fn open(&self, tree: &Self::Tree, inside: &Inside<'_>, spot: &Spot) -> Opened<Counted> {
        let mut found = Counted::new(inside.path, spot.kind, spot.category.clone());
        match inside.open() {
            Ok(frame) => Opened::Folder(frame, found),
            Err(e) => {
                found
                    .issues
                    .error(inside.path, &self.roots[tree.0].name, &e);
                Opened::Skip(Some(found))
            }
        }
    }

    fn list(
        &self,
        tree: &Self::Tree,
        folder: &mut Folder<'_, Self>,
        spot: &Spot,
        found: &mut Counted,
    ) -> io::Result<()> {
        let name = &self.roots[tree.0].name;
        let issues = &mut found.issues;
        while !self.full() {
            folder.go_on()?;
            let entry = match folder.next_inventory(|p, r, code| issues.add(p, name, r, code)) {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(e) => {
                    issues.listing(folder.path(), name, &e);
                    break;
                }
            };
            self.entries.fetch_add(1, Ordering::Relaxed);
            match entry {
                Entry::Skipped => (), // The inventory callback already recorded it.
                Entry::Directory(path, number) => {
                    let deep = spot.depth >= MAX_DEPTH;
                    if deep || path.as_os_str().len() > 2048 {
                        let reason = if deep { DEPTH_LIMIT } else { LENGTH_LIMIT };
                        issues.add(&path, name, reason, None);
                        self.limited.store(true, Ordering::Relaxed);
                        continue;
                    }
                    if self.plan.roots.contains_key(&path) {
                        continue;
                    }
                    let kind = classify(spot.kind, &path, true);
                    let category = if kind == spot.kind {
                        spot.category.clone()
                    } else {
                        path.as_path().into()
                    };
                    let depth = spot.depth + 1;
                    folder.enter(
                        path,
                        number,
                        Spot {
                            kind,
                            category,
                            depth,
                        },
                    );
                }
                Entry::File(file) | Entry::Link(file) | Entry::Special(file) => {
                    let log = classify(spot.kind, &file.path, false) != spot.kind;
                    found.files.push((file.id, file.bytes, log));
                }
            }
        }
        Ok(())
    }

    fn files(&self, _: &Self::Tree, _: Vec<Entry>) -> io::Result<Counted> {
        unreachable!("app storage never opens a file")
    }

    fn finish(
        &self,
        _: usize,
        tree: &Self::Tree,
        found: io::Result<Parts<Counted>>,
    ) -> Self::Output {
        let found = found?;
        spacemap::revalidate_directories(&tree.1)?;
        let mut folders = Vec::new();
        found.all(|folder| folders.push(folder));
        Ok(folders)
    }
}

#[derive(Default)]
struct Count {
    seen: HashSet<(u64, u64)>,
    parts: BTreeMap<(String, Kind, PathBuf), (u64, u64)>,
    issues: Issues,
    limited: bool,
}

impl Count {
    /// Add an app's folders. A file with several names counts for the first.
    fn add(&mut self, root: &Root, folders: Vec<Counted>) {
        for folder in folders {
            self.issues.append(folder.issues);
            if self.parts.len() >= MAX_PARTS {
                self.limited |= !folder.files.is_empty();
                continue;
            }
            let mut sums = [(0u64, 0u64); 2];
            for (id, len, log) in folder.files {
                if self.seen.insert(id) {
                    let (bytes, files) = &mut sums[usize::from(log)];
                    *bytes = bytes.saturating_add(len);
                    *files += 1;
                }
            }
            for ((bytes, files), (kind, path)) in sums
                .into_iter()
                .zip([(folder.kind, &folder.category), (Logs, &folder.folder)])
            {
                if files == 0 {
                    continue;
                }
                let part = self
                    .parts
                    .entry((root.name.clone(), kind, path.to_path_buf()))
                    .or_default();
                part.0 = part.0.saturating_add(bytes);
                part.1 += files;
            }
        }
    }

    fn finish(self) -> Inventory {
        let mut grouped = BTreeMap::new();
        for ((name, kind, folder), (bytes, files)) in self.parts {
            let app = grouped
                .entry(name.to_lowercase())
                .or_insert_with(|| Profile {
                    name,
                    bytes: 0,
                    files: 0,
                    parts: vec![],
                    removal: None,
                });
            app.bytes = app.bytes.saturating_add(bytes);
            app.files += files;
            app.parts.push(Part {
                kind,
                folder,
                bytes,
                files,
            });
        }
        let mut apps: Vec<_> = grouped.into_values().collect();
        for app in &mut apps {
            app.parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
        }
        apps.sort_by_key(|app| std::cmp::Reverse(app.bytes));
        Inventory {
            apps,
            skipped: self.issues.total,
            issues: self.issues.rows,
            limited: self.limited,
        }
    }
}

fn measure(plan: &Plan<'_>, limit: usize) -> io::Result<Inventory> {
    check(plan.stop)?;
    let mut count = Count {
        issues: plan.issues.clone(),
        limited: plan.limited,
        ..Default::default()
    };
    // Explicit application/game locations get first claim on hard links.
    let mut roots: Vec<_> = plan.roots.values().collect();
    roots.sort_by_key(|root| std::cmp::Reverse(root.source));
    let mut lanes = Lanes::default();
    let places: Vec<_> = roots.iter().map(|root| lanes.drive(&root.path)).collect();
    let meter = Meter {
        plan,
        roots: &roots,
        limit,
        entries: AtomicUsize::new(0),
        limited: AtomicBool::new(false),
    };
    let threads = threads::Plan::new(lanes.media);
    walk::walk(&meter, threads, &places, plan.stop, |next| {
        for root in &roots {
            let folders = next().ok_or(io::ErrorKind::Interrupted)?;
            count.add(root, folders?);
        }
        io::Result::Ok(())
    })?;
    check(plan.stop)?;
    for (name, kind, folder, bytes, files) in &plan.known {
        let part = count
            .parts
            .entry((name.clone(), *kind, folder.clone()))
            .or_default();
        part.0 = part.0.saturating_add(*bytes);
        part.1 += files;
    }
    count.limited |= meter.limited.load(Ordering::Relaxed);
    let mut inventory = count.finish();
    for app in &mut inventory.apps {
        app.removal = plan.removal(&app.name);
    }
    Ok(inventory)
}

pub(crate) fn scan(stop: &AtomicBool) -> io::Result<Inventory> {
    let folders = Folders::find()?;
    let mut plan = Plan::new(stop);
    let installed = apps::installed(stop)?;
    plan.limited |= installed.partial;
    plan.menu(&installed, &folders);
    for root in steam::found() {
        plan.insert(root.clone(), "Steam", Essential, Source::Known);
        plan.steam(&root)?;
    }
    plan.account(&folders)?;
    plan.snaps(&installed);
    measure(&plan, MAX_ENTRIES)
}

pub(crate) fn demo() -> Inventory {
    let mut count = Count::default();
    count.issues.add(
        Path::new("/var/lib/studio-canvas/private"),
        "Studio Canvas",
        "Your account has no access to this location.",
        Some(13),
    );
    count.issues.add(
        Path::new("/home/demo/.cache/orbit-browser/Session"),
        "Orbit Browser",
        "The entry changed during the scan.",
        None,
    );
    count.issues.add(
        Path::new("/mnt/data/SteamLibrary/steamapps/common/Northwind Valley/Mods"),
        "Northwind Valley",
        "Another drive is mounted here.",
        None,
    );
    for (name, kind, path, mib, files) in [
        (
            "Northwind Valley",
            Essential,
            "/mnt/data/SteamLibrary/steamapps/common/Northwind Valley",
            32_400,
            9421,
        ),
        (
            "Northwind Valley",
            Workshop,
            "/mnt/data/SteamLibrary/steamapps/workshop/content/782410",
            8900,
            1674,
        ),
        (
            "Northwind Valley",
            Cache,
            "/mnt/data/SteamLibrary/steamapps/shadercache/782410",
            2650,
            788,
        ),
        (
            "Northwind Valley",
            User,
            "/home/demo/.local/share/Northwind Valley",
            720,
            98,
        ),
        (
            "Northwind Valley",
            Logs,
            "/home/demo/.local/share/Northwind Valley/Logs",
            84,
            26,
        ),
        ("Studio Canvas", Essential, "/opt/studio-canvas", 8820, 3472),
        ("Studio Canvas", Shared, "/var/lib/studio-canvas", 1400, 133),
        (
            "Studio Canvas",
            Cache,
            "/home/demo/.cache/studio-canvas",
            4650,
            1360,
        ),
        (
            "Studio Canvas",
            User,
            "/home/demo/.config/studio-canvas",
            1250,
            287,
        ),
        (
            "Orbit Browser",
            User,
            "/home/demo/.config/orbit-browser",
            3400,
            728,
        ),
        (
            "Orbit Browser",
            Cache,
            "/home/demo/.cache/orbit-browser",
            5100,
            3729,
        ),
        ("Orbit Browser", Essential, "/opt/orbit-browser", 650, 527),
        (
            "Steam",
            Essential,
            "/home/demo/.local/share/Steam",
            1365,
            1180,
        ),
        (
            "Steam",
            Cache,
            "/home/demo/.local/share/Steam/config/htmlcache",
            1820,
            837,
        ),
        (
            "Notes & Co",
            User,
            "/home/demo/.local/share/notes-and-co",
            1094,
            342,
        ),
        (
            "Notes & Co",
            Unknown,
            "/home/demo/.local/state/notes-and-co",
            365,
            38,
        ),
        (
            "Pocket Radio",
            Cache,
            "/home/demo/.var/app/com.example.PocketRadio/cache",
            712,
            1200,
        ),
        (
            "Pocket Radio",
            Essential,
            "/var/lib/flatpak/app/com.example.PocketRadio",
            181,
            402,
        ),
        (
            "Lumen Chat",
            User,
            "/home/demo/.config/lumen-chat",
            492,
            489,
        ),
        (
            "Lumen Chat",
            Cache,
            "/home/demo/.config/lumen-chat/GPUCache",
            248,
            321,
        ),
        (
            "Field Journal",
            User,
            "/home/demo/.local/share/field-journal",
            346,
            221,
        ),
    ] {
        count
            .parts
            .insert((name.into(), kind, path.into()), (mib * 1024 * 1024, files));
    }
    let mut inventory = count.finish();
    for app in &mut inventory.apps {
        app.removal = Some(Uninstall {
            how: Removal::Package(app.name.clone()),
            names: Vec::new(),
        });
    }
    inventory
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = crate::Core::tests_folder().join(format!(
                "sc-footprint-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let p = self.0.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, bytes).unwrap();
            p
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    type Entry<'a> = (&'a str, Option<Removal>, &'a Path, Option<(u64, u64)>);

    fn menu(apps: &[Entry<'_>]) -> apps::Installed {
        let app = |(name, removal, folder, known): &Entry<'_>| apps::App {
            name: (*name).to_owned(),
            removal: removal.clone(),
            folder: folder.to_path_buf(),
            known: *known,
            names: vec![(*name).to_owned(), format!("org.example.{name}")],
        };
        apps::Installed {
            apps: apps.iter().map(app).collect(),
            partial: false,
        }
    }

    fn home(fixture: &Fixture) -> Folders {
        let home = fixture.0.join("home");
        Folders {
            cache: home.join(".cache"),
            config: home.join(".config"),
            data: home.join(".local/share"),
            state: home.join(".local/state"),
            home,
        }
    }

    #[test]
    fn only_an_app_that_something_can_uninstall_has_the_button() {
        let fixture = Fixture::new();
        for file in [
            "Apps/Loose/tool",
            "home/.cache/canvas/a",
            "home/.config/Loose/settings.ini",
            "home/.var/app/org.example.Canvas/data/x",
            "home/.cache/cache-of-something/a.bin",
            "home/.local/share/Trash/files/old",
            "home/.cache/fontconfig/x",
            "home/.cache/mozilla/browser/x",
        ] {
            fixture.write(file, b"123");
        }
        let package = Removal::Package("canvas".into());
        let loose = fixture.0.join("Apps/Loose");
        let browser = Removal::Snap("browser".into());
        let all = menu(&[
            (
                "Canvas",
                Some(package.clone()),
                Path::new("/usr/lib/canvas"),
                Some((70_000, 2)),
            ),
            ("Loose", None, &loose, None),
            (
                "Browser",
                Some(browser),
                Path::new("/snap/browser"),
                Some((9, 1)),
            ),
        ]);
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        let folders = home(&fixture);
        plan.menu(&all, &folders);
        plan.account(&folders).unwrap();
        plan.roots.retain(|path, _| path.starts_with(&fixture.0));
        let data = measure(&plan, 1000).unwrap();
        let app = |name: &str| data.apps.iter().find(|app| app.name == name).unwrap();
        let canvas = app("Canvas");
        assert_eq!(canvas.removal.as_ref().unwrap().how, package);
        // The package manager has counted the program.
        assert_eq!(canvas.parts[0].kind, Essential);
        assert_eq!((canvas.parts[0].bytes, canvas.parts[0].files), (70_000, 2));
        assert_eq!(canvas.files, 4);
        assert!(app("Loose").removal.is_none());
        assert_eq!(app("Loose").files, 2);
        assert!(app("cache-of-something").removal.is_none());
        // Firefox and Thunderbird have their folders in Mozilla's.
        assert_eq!(app("Browser").files, 2);
        assert_eq!(app(SHARED).files, 1);
        assert!(!data.apps.iter().any(|app| app.name == "Trash"));
    }

    #[test]
    fn manifest_files_are_not_registered_as_app_folders() {
        let fixture = Fixture::new();
        let file = fixture.write("appmanifest_42.acf", b"data");
        fixture.write("RealApp/program.exe", b"123");
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        assert_eq!(plan.discover_entries(&fixture.0, true).unwrap(), vec![file]);
        plan.folders(&fixture.0, Essential, false).unwrap();
        assert_eq!(plan.roots.len(), 1);
        let data = measure(&plan, 100).unwrap();
        assert_eq!(data.skipped, 0);
        assert_eq!(data.apps[0].name, "RealApp");
    }

    #[test]
    fn folders_that_every_app_uses_are_not_apps() {
        let fixture = Fixture::new();
        fixture.write("mesa_shader_cache/a/b", vec![1; 9000]);
        fixture.write("gtk-4.0/settings.ini", b"123");
        fixture.write("RealApp/data", b"1");
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        plan.folders(&fixture.0, User, false).unwrap();
        let data = measure(&plan, 100).unwrap();
        let apps: Vec<_> = data
            .apps
            .iter()
            .map(|a| (a.name.as_str(), a.files))
            .collect();
        assert_eq!(apps, [(SHARED, 2), ("RealApp", 1)]);
        assert!(data.apps[0].parts.iter().all(|part| part.kind == Shared));
    }

    #[test]
    fn combines_profiles_breaks_out_caches_and_deduplicates_links() {
        let f = Fixture::new();
        let binary = f.write("Programs/Studio/app", vec![1; 40_000]);
        f.write("Local/Studio/Cache/one", vec![1; 30_000]);
        f.write("Local/Studio/Logs/error.log", vec![1; 20_000]);
        f.write("Local/Studio/profile", vec![1; 10_000]);
        fs::hard_link(&binary, f.0.join("Local/Studio/link")).unwrap();
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        plan.remember("Studio", "Studio");
        plan.folders(&f.0.join("Programs"), Essential, false)
            .unwrap();
        plan.folders(&f.0.join("Local"), User, false).unwrap();
        plan.insert(
            f.0.join("Programs/Studio"),
            "Studio",
            Essential,
            Source::Installed,
        );
        plan.insert(f.0.join("Programs"), "Vendor", Shared, Source::Folder);
        let data = measure(&plan, 100).unwrap();
        assert_eq!(data.apps.len(), 1);
        let app = &data.apps[0];
        assert_eq!((app.name.as_str(), app.files), ("Studio", 4));
        // What counts is the space on the drive, and a file with two names
        // takes it up once.
        let on_drive = |bytes: u64| bytes.next_multiple_of(4096);
        assert_eq!(
            app.parts
                .iter()
                .map(|p| (p.kind, p.bytes))
                .collect::<Vec<_>>(),
            [
                (Essential, on_drive(40_000)),
                (Cache, on_drive(30_000)),
                (Logs, on_drive(20_000)),
                (User, on_drive(10_000))
            ]
        );
        assert_eq!(fs::read(binary).unwrap().len(), 40_000);
        assert!(!data.limited);
    }

    #[test]
    fn game_manifest_joins_external_library_workshop_shaders_and_saves() {
        let f = Fixture::new();
        let lib = f.0.join("Elsewhere");
        f.write(
            "Steam/steamapps/libraryfolders.vdf",
            format!(
                r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
                lib.display()
            ),
        );
        f.write(
            "Elsewhere/steamapps/appmanifest_77.acf",
            br#""AppState" { "appid" "77" "installdir" "Game" "name" "Test game" }"#,
        );
        f.write(
            "Elsewhere/steamapps/appmanifest_78.acf",
            br#""AppState" { "appid" "78" "installdir" "../wrong" "name" "Bad game" }"#,
        );
        f.write(
            "Elsewhere/steamapps/appmanifest_79.acf",
            br#""AppState" { "appid" "79" "installdir" "Proton 9.0" "name" "Proton 9.0" }"#,
        );
        f.write("Elsewhere/steamapps/common/Proton 9.0/proton", b"1");
        f.write("Elsewhere/steamapps/common/Game/app", vec![1; 40_000]);
        f.write("Elsewhere/steamapps/wrong/file", b"must not count");
        f.write(
            "Elsewhere/steamapps/workshop/content/77/mod",
            vec![1; 30_000],
        );
        f.write("Elsewhere/steamapps/shadercache/77/cache", vec![1; 20_000]);
        f.write("Steam/userdata/12345/77/save", vec![1; 10_000]);
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        plan.steam(&f.0.join("Steam")).unwrap();
        let data = measure(&plan, 100).unwrap();
        assert_eq!(data.apps.len(), 2);
        let app = &data.apps[0];
        assert_eq!((app.name.as_str(), app.files), ("Test game", 4));
        // Proton is there for every game, and Steam takes care of it.
        assert_eq!(data.apps[1].name, "Proton 9.0");
        assert_eq!(data.apps[1].parts[0].kind, Shared);
        assert!(data.apps[1].removal.is_none());
        assert_eq!(
            app.parts.iter().map(|p| p.kind).collect::<Vec<_>>(),
            [Essential, Workshop, Cache, User]
        );
        // Steam uninstalls it by its number. The manifest is gone afterwards.
        assert_eq!(
            app.removal.as_ref().unwrap().how,
            Removal::Game(77, lib.join("steamapps/appmanifest_77.acf"))
        );
    }

    #[test]
    fn conflict_assigned_once_to_shared_and_budgets_are_visible() {
        let f = Fixture::new();
        f.write("common/a", b"a");
        f.write("common/b", b"b");
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        for name in ["App A", "App B"] {
            plan.insert(f.0.join("common"), name, Essential, Source::Installed);
        }
        let data = measure(&plan, 1).unwrap();
        assert!(data.limited);
        assert_eq!(data.apps[0].name, SHARED);
        assert_eq!(data.apps[0].parts[0].kind, Shared);
        assert_eq!(data.apps[0].files, 1);
        plan.remaining = 0;
        assert!(plan.children(&f.0).unwrap().is_empty());
        assert!(plan.limited);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            measure(&plan, 100).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn neither_nested_links_nor_linked_roots_are_followed() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        f.write("ordinary/keep", b"123");
        f.write("other/private", b"unrelated data");
        symlink(f.0.join("other"), f.0.join("ordinary/link")).unwrap();
        symlink(f.0.join("other"), f.0.join("redirected")).unwrap();
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        plan.insert(f.0.join("ordinary"), "App", Essential, Source::Folder);
        plan.insert(f.0.join("redirected"), "Link", Unknown, Source::Folder);
        let data = measure(&plan, 100).unwrap();
        // The link itself is one of the app's files.
        assert_eq!(data.apps.len(), 1);
        assert_eq!(data.apps[0].files, 2);
        assert_eq!(data.issues.len(), 1);
        assert_eq!(data.issues[0].app, "Link");
        assert_eq!(Path::new(&data.issues[0].path), f.0.join("redirected"));
    }

    #[test]
    fn skipped_details_preserve_errors_and_totals_when_bounded() {
        let mut issues = Issues::default();
        let error = io::Error::from_raw_os_error(5);
        issues.error(Path::new("folder\\file\nname"), "App", &error);
        assert_eq!(issues.rows[0].os_error, Some(5));
        assert!(!issues.rows[0].path.contains('\n'));
        for _ in 0..MAX_ISSUES + 1 {
            issues.add(Path::new("item"), "", LENGTH_LIMIT, None);
        }
        assert_eq!(issues.rows.len(), MAX_ISSUES);
        assert_eq!(issues.total, MAX_ISSUES + 2);
        let mut limited = Issues {
            bytes: MAX_ISSUE_BYTES - 1,
            ..Default::default()
        };
        limited.add(Path::new("item"), "", LENGTH_LIMIT, None);
        assert_eq!(limited.total, 1);
        assert!(limited.rows.is_empty());
    }

    #[test]
    fn malformed_game_record_has_a_path_even_without_a_measured_app() {
        let f = Fixture::new();
        let file = f.write("steamapps/appmanifest_42.acf", b"invalid");
        let stop = AtomicBool::new(false);
        let mut plan = Plan::new(&stop);
        plan.steam(&f.0).unwrap();
        let data = measure(&plan, 100).unwrap();
        assert!(data.apps.is_empty());
        assert_eq!(data.skipped, 1);
        assert_eq!(data.issues.len(), 1);
        assert_eq!(Path::new(&data.issues[0].path), file);
        assert_eq!(data.issues[0].reason, MANIFEST);
    }

    #[test]
    fn demo_totals_match_visible_parts() {
        let data = demo();
        assert!(data.apps.len() > 5);
        assert_eq!((data.skipped, data.issues.len()), (3, 3));
        for app in data.apps {
            assert_eq!(app.bytes, app.parts.iter().map(|p| p.bytes).sum::<u64>());
            assert_eq!(app.files, app.parts.iter().map(|p| p.files).sum::<u64>());
        }
    }
}
