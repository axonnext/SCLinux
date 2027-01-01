//! The apps that are installed, from the menu of the desktop. Who can take one
//! off again depends on where it is from: a package manager, Flatpak, Snap,
//! Steam, or nobody if it is only a file.
use super::{
    administrator,
    catalog::old,
    platform::{
        self,
        desktop::{self, Folders},
        files,
    },
    threads,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// How an app is taken off.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Removal {
    /// By the package manager of the system, with this name.
    Package(String),
    Flatpak {
        /// Only this account has it.
        user: bool,
        id: String,
    },
    Snap(String),
    /// By Steam, with this number. The file is there while it is installed.
    Game(u32, PathBuf),
    /// It is this one file, such as an AppImage. It goes to the Trash with its
    /// entry in the menu.
    File(PathBuf, PathBuf),
}

/// Why an app is still there.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) enum Kept {
    /// Other packages need it.
    Needed,
    /// Nobody entered the password.
    Password,
    Failed,
}

impl Kept {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Needed => "Other packages need this app, so it was not removed.",
            Self::Password => "The password was not entered.",
            Self::Failed => "The app could not be removed.",
        }
    }
}

impl std::convert::From<io::Error> for Kept {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::PermissionDenied => Self::Password,
            _ => Self::Failed,
        }
    }
}

/// An app in the menu.
#[derive(Clone, Debug)]
pub(crate) struct App {
    pub(crate) name: String,
    /// `None` if nobody can say where it is from.
    pub(crate) removal: Option<Removal>,
    /// Where it is, or most of it.
    pub(crate) folder: PathBuf,
    /// Its size and how many files it has, where a package manager knows.
    pub(crate) known: Option<(u64, u64)>,
    /// What its folders in the home folder can be called.
    pub(crate) names: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Installed {
    pub(crate) apps: Vec<App>,
    /// The package manager couldn't be asked.
    pub(crate) partial: bool,
}

/// An entry in the menu, from a file that ends with `.desktop`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    /// The program that it starts, and what it says about its window.
    pub(crate) program: String,
    pub(crate) class: String,
    /// It isn't shown in the menu.
    pub(crate) hidden: bool,
}

impl Entry {
    /// `languages` are the ones that the desktop uses, the best one first.
    pub(crate) fn read(text: &str, languages: &[String]) -> Option<Self> {
        let mut entry = Self::default();
        let (mut inside, mut best, mut app) = (false, usize::MAX, false);
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                if inside {
                    break;
                }
                inside = line == "[Desktop Entry]";
                continue;
            }
            let Some((key, value)) = line.split_once('=').filter(|_| inside) else {
                continue;
            };
            let (key, value) = (key.trim_end(), value.trim_start());
            match key {
                "Type" => app = value == "Application",
                "Exec" => entry.program = program_of(value),
                "StartupWMClass" => entry.class = value.to_owned(),
                "NoDisplay" | "Hidden" => entry.hidden |= value == "true",
                "Name" if best == usize::MAX => entry.name = plain(value),
                _ => {
                    let language = key.strip_prefix("Name[").and_then(|k| k.strip_suffix(']'));
                    let place = language
                        .and_then(|language| languages.iter().position(|own| own == language));
                    if let Some(place) = place.filter(|place| *place < best) {
                        best = place;
                        entry.name = plain(value);
                    }
                }
            }
        }
        (app && !entry.name.is_empty()).then_some(entry)
    }
}

/// A text in such a file, without the signs for a line or a space.
fn plain(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut letters = value.chars();
    while let Some(letter) = letters.next() {
        text.push(match letter {
            '\\' => match letters.next() {
                Some('s' | 'n' | 't' | 'r') => ' ',
                Some(other) => other,
                None => '\\',
            },
            other => other,
        });
    }
    text.trim().to_owned()
}

/// The program in a command, without what it is given.
pub(crate) fn program_of(command: &str) -> String {
    let words = words(command);
    let mut words = words.iter().map(String::as_str).peekable();
    // `env NAME=value program` sets something for it first.
    if words.peek().is_some_and(|word| word.ends_with("env")) {
        words.next();
        while words.peek().is_some_and(|word| word.contains('=')) {
            words.next();
        }
    }
    words.next().unwrap_or_default().to_owned()
}

/// The words of a command. Quotes keep those with spaces together.
fn words(command: &str) -> Vec<String> {
    let mut all = Vec::new();
    let (mut word, mut quoted, mut any) = (String::new(), false, false);
    let mut letters = command.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '"' => (quoted, any) = (!quoted, true),
            '\\' => word.extend(letters.next()),
            ' ' | '\t' if !quoted => {
                if any || !word.is_empty() {
                    all.push(std::mem::take(&mut word));
                }
                any = false;
            }
            other => word.push(other),
        }
    }
    if any || !word.is_empty() {
        all.push(word);
    }
    all
}

/// The languages of the desktop, as its files have them: `de_CH`, then `de`.
pub(crate) fn languages() -> Vec<String> {
    let set = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()));
    let listed = env::var("LANGUAGE").unwrap_or_default();
    let mut all = Vec::new();
    for language in listed.split(':').chain(set.as_deref()) {
        let language = language.split(['.', '@']).next().unwrap_or_default();
        for name in [language, language.split('_').next().unwrap_or_default()] {
            if !name.is_empty() && name != "C" && !all.iter().any(|known| known == name) {
                all.push(name.to_owned());
            }
        }
    }
    all
}

/// Where a menu entry is from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Origin {
    System,
    Flatpak { user: bool },
    Snap,
    Own,
}

/// The folders with the entries of the menu.
fn menus(folders: &Folders) -> Vec<(PathBuf, Origin)> {
    let data = &folders.data;
    let flatpak = "exports/share/applications";
    vec![
        ("/usr/share/applications".into(), Origin::System),
        ("/usr/local/share/applications".into(), Origin::System),
        (
            Path::new("/var/lib/flatpak").join(flatpak),
            Origin::Flatpak { user: false },
        ),
        (
            data.join("flatpak").join(flatpak),
            Origin::Flatpak { user: true },
        ),
        ("/var/lib/snapd/desktop/applications".into(), Origin::Snap),
        (data.join("applications"), Origin::Own),
    ]
}

/// What a package manager knows about a package.
#[derive(Clone, Debug, Default, PartialEq)]
struct Package {
    name: String,
    bytes: u64,
    files: Vec<PathBuf>,
}

/// Which package each of these files is from.
fn packages(files: &HashSet<PathBuf>) -> Option<Vec<Package>> {
    if Path::new("/var/lib/dpkg/info").is_dir() {
        debian(files, Path::new("/var/lib/dpkg"))
    } else if Path::new("/var/lib/pacman/local").is_dir() {
        arch(files, Path::new("/var/lib/pacman/local"))
    } else {
        rpm(files)
    }
}

/// dpkg has a list of files for each package.
fn debian(files: &HashSet<PathBuf>, place: &Path) -> Option<Vec<Package>> {
    let lists: Vec<_> = fs::read_dir(place.join("info"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let package = name.strip_suffix(".list")?;
            let package = package.split(':').next().unwrap_or(package);
            Some((package.to_owned(), entry.path()))
        })
        .collect();
    let found = threads::map(lists.len(), |index| {
        let (name, path) = &lists[index];
        let list = fs::read(path).ok()?;
        let list = String::from_utf8_lossy(&list);
        // Most packages have nothing in the menu.
        if !list.contains("/share/applications/") {
            return None;
        }
        let own: Vec<_> = list.lines().map(PathBuf::from).collect();
        own.iter()
            .any(|file| files.contains(file))
            .then(|| Package {
                name: name.clone(),
                bytes: 0,
                files: without_folders(own),
            })
    });
    let mut found: Vec<_> = found.into_iter().flatten().collect();
    let status = fs::read(place.join("status")).ok()?;
    let status = String::from_utf8_lossy(&status);
    let mut sizes: HashMap<&str, u64> = HashMap::new();
    for entry in status.split("\n\n") {
        let field = |name: &str| {
            let mut lines = entry.lines();
            lines
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        let size = field("Installed-Size:").and_then(|size| size.parse::<u64>().ok());
        if let (Some(name), Some(size)) = (field("Package:"), size) {
            sizes.insert(name, size.saturating_mul(1024));
        }
    }
    for package in &mut found {
        package.bytes = sizes.get(package.name.as_str()).copied().unwrap_or(0);
    }
    Some(found)
}

/// A list has every folder right before what is in it.
fn without_folders(list: Vec<PathBuf>) -> Vec<PathBuf> {
    let folder = |index: usize| {
        let next = list.get(index + 1);
        next.is_some_and(|next| next != &list[index] && next.starts_with(&list[index]))
    };
    let keep: Vec<_> = (0..list.len()).map(|index| !folder(index)).collect();
    let pairs = list.into_iter().zip(keep);
    pairs
        .filter(|(_, keep)| *keep)
        .map(|(path, _)| path)
        .collect()
}

/// pacman has a folder for each package.
fn arch(files: &HashSet<PathBuf>, place: &Path) -> Option<Vec<Package>> {
    let folders: Vec<_> = fs::read_dir(place)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    let found = threads::map(folders.len(), |index| {
        let list = fs::read(folders[index].join("files")).ok()?;
        let list = String::from_utf8_lossy(&list);
        if !list.contains("/share/applications/") {
            return None;
        }
        let own: Vec<_> = list
            .lines()
            .skip_while(|line| *line != "%FILES%")
            .skip(1)
            .take_while(|line| !line.is_empty())
            .filter(|line| !line.ends_with('/'))
            .map(|line| Path::new("/").join(line))
            .collect();
        if !own.iter().any(|file| files.contains(file)) {
            return None;
        }
        let about = fs::read_to_string(folders[index].join("desc")).ok()?;
        let after = |title: &str| {
            let mut lines = about.lines().skip_while(|line| *line != title);
            lines.nth(1)
        };
        Some(Package {
            name: after("%NAME%")?.to_owned(),
            bytes: after("%SIZE%")
                .and_then(|size| size.parse().ok())
                .unwrap_or(0),
            files: own,
        })
    });
    Some(found.into_iter().flatten().collect())
}

/// RPM has to be asked.
fn rpm(files: &HashSet<PathBuf>) -> Option<Vec<Package>> {
    if files.is_empty() {
        return Some(Vec::new());
    }
    let format = "\\t%{NAME}\\t%{SIZE}\\n[%{FILENAMES}\\n]";
    let mut command = Command::new("/usr/bin/rpm");
    command.args(["-qf", "--qf", format]).args(files);
    command.env("LC_ALL", "C.UTF-8");
    // It fails if one of the files is from no package.
    let text = old::said(command, Duration::from_secs(30));
    let found = rpm_packages(&text);
    (!found.is_empty()).then_some(found)
}

fn rpm_packages(text: &str) -> Vec<Package> {
    let mut all: BTreeMap<String, Package> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if let Some(head) = line.strip_prefix('\t') {
            let (name, size) = head.split_once('\t').unwrap_or((head, ""));
            // It comes once for each of its files in the menu.
            current = (!all.contains_key(name)).then(|| name.to_owned());
            if current.is_some() {
                let package = Package {
                    name: name.to_owned(),
                    bytes: size.parse().unwrap_or(0),
                    files: Vec::new(),
                };
                all.insert(name.to_owned(), package);
            }
        } else if let Some(package) = current.as_ref().and_then(|name| all.get_mut(name))
            && line.starts_with('/')
        {
            package.files.push(line.into());
        }
    }
    for package in all.values_mut() {
        package.files = without_folders(std::mem::take(&mut package.files));
    }
    all.into_values().collect()
}

/// The folder that only this package has, such as `/usr/lib/firefox`, or the
/// program if it has none.
fn main_folder(package: &Package, program: &Path) -> PathBuf {
    let mut counts: HashMap<&Path, usize> = HashMap::new();
    for file in &package.files {
        for top in [
            "/opt",
            "/usr/lib",
            "/usr/lib64",
            "/usr/libexec",
            "/usr/share",
        ] {
            let Ok(below) = file.strip_prefix(top) else {
                continue;
            };
            let first = below.components().next().map(|part| part.as_os_str());
            let common = [
                "applications",
                "doc",
                "icons",
                "locale",
                "man",
                "metainfo",
                "mime",
                "help",
                "glib-2.0",
                "pixmaps",
                "appdata",
                "bash-completion",
                "lintian",
                "dbus-1",
                "licenses",
                "x86_64-linux-gnu",
            ];
            if first.is_some_and(|first| !common.iter().any(|name| first == *name)) {
                let depth = below.components().count() - 1;
                if let Some(folder) = file.ancestors().nth(depth).filter(|_| depth > 0) {
                    *counts.entry(folder).or_default() += 1;
                }
            }
        }
    }
    let most = counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)));
    most.map_or_else(|| program.to_owned(), |(folder, _)| folder.to_owned())
}

/// Every app in the menu, once.
pub(crate) fn installed(stop: &AtomicBool) -> io::Result<Installed> {
    let folders = Folders::find()?;
    let languages = languages();
    let mut entries = Vec::new();
    for (menu, from) in menus(&folders) {
        for (id, path) in entries_in(&menu) {
            if stop.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if let Some(entry) = read_entry(&path, &languages) {
                entries.push((from, id, path, entry));
            }
        }
    }
    let wanted: HashSet<_> = entries
        .iter()
        .filter(|(from, .., entry)| *from == Origin::System && !entry.hidden)
        .map(|(_, _, path, _)| path.clone())
        .collect();
    let packages = packages(&wanted);
    let mut all = Installed {
        apps: Vec::new(),
        partial: packages.is_none(),
    };
    let packages = packages.unwrap_or_default();
    let owner: HashMap<&Path, &Package> = packages
        .iter()
        .flat_map(|package| {
            package
                .files
                .iter()
                .map(move |file| (file.as_path(), package))
        })
        .collect();
    let mut seen = HashSet::new();
    for (from, id, path, entry) in entries {
        if entry.hidden {
            continue;
        }
        let Some(app) = app(from, &id, &path, entry, &owner, &folders) else {
            continue;
        };
        // One package can have several entries, such as an office suite.
        let key = match &app.removal {
            Some(removal) => format!("{removal:?}"),
            None => app.name.to_lowercase(),
        };
        if seen.insert(key) {
            all.apps.push(app);
        }
    }
    Ok(all)
}

fn entries_in(menu: &Path) -> Vec<(String, PathBuf)> {
    let list = fs::read_dir(menu).ok().into_iter().flatten().flatten();
    let mut all: Vec<_> = list
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some((name.strip_suffix(".desktop")?.to_owned(), entry.path()))
        })
        .collect();
    all.sort();
    all
}

fn read_entry(path: &Path, languages: &[String]) -> Option<Entry> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1 << 20 {
        return None;
    }
    Entry::read(&String::from_utf8_lossy(&fs::read(path).ok()?), languages)
}

fn app(
    from: Origin,
    id: &str,
    path: &Path,
    entry: Entry,
    owner: &HashMap<&Path, &Package>,
    folders: &Folders,
) -> Option<App> {
    let program = Path::new(&entry.program);
    let found = if program.is_absolute() {
        Some(program.to_owned())
    } else {
        desktop::find_program(&entry.program)
    };
    let real = found.and_then(|path| path.canonicalize().ok());
    let mut names = vec![entry.name.clone(), id.to_owned()];
    names.extend(
        [&entry.class]
            .into_iter()
            .filter(|name| !name.is_empty())
            .cloned(),
    );
    let stem = program.file_name().and_then(|name| name.to_str());
    let mut app = App {
        name: entry.name,
        removal: None,
        folder: real.clone().unwrap_or_else(|| path.to_owned()),
        known: None,
        names: Vec::new(),
    };
    match from {
        Origin::System => {
            if let Some(package) = owner.get(path) {
                // These systems come as a whole, and nobody takes one part off.
                if !Path::new("/run/ostree-booted").exists() {
                    app.removal = Some(Removal::Package(package.name.clone()));
                }
                app.folder = main_folder(package, &app.folder);
                app.known = Some((package.bytes, package.files.len() as u64));
                names.push(package.name.clone());
            }
            names.extend(stem.map(str::to_owned));
        }
        Origin::Flatpak { user } => {
            let top = if user {
                folders.data.join("flatpak")
            } else {
                "/var/lib/flatpak".into()
            };
            // An app can have several entries, and they begin with its name.
            let installed = |name: &str| top.join("app").join(name).is_dir();
            let mut name = id;
            while !installed(name) {
                name = name.rsplit_once('.')?.0;
            }
            app.folder = top.join("app").join(name);
            app.removal = Some(Removal::Flatpak {
                user,
                id: name.to_owned(),
            });
            names.push(name.to_owned());
        }
        Origin::Snap => {
            let name = id.split_once('_').map_or(id, |(name, _)| name);
            app.folder = Path::new("/var/lib/snapd/snaps").to_owned();
            app.known = Some(snap_sizes(&app.folder, |snap| snap == name));
            app.removal = Some(Removal::Snap(name.to_owned()));
            names.push(name.to_owned());
        }
        Origin::Own => {
            // Steam makes an entry for each game, and knows them itself.
            if entry.program == "steam" && entry_for_game(path) {
                return None;
            }
            let real = real?;
            names.extend(stem.map(str::to_owned));
            if real.starts_with(&folders.home) || real.starts_with("/opt") {
                let image = real
                    .extension()
                    .is_some_and(|end| end.eq_ignore_ascii_case("appimage"));
                if image {
                    let look = files::look_at(&real).ok()?;
                    app.known = Some((look.disk(), 1));
                    app.removal = Some(Removal::File(real, path.to_owned()));
                } else {
                    app.folder = own_folder(&real, &folders.home);
                }
            } else {
                // Somebody changed the entry of a program of the system.
                return None;
            }
        }
    }
    names.sort();
    names.dedup();
    app.names = names;
    Some(app)
}

fn entry_for_game(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.contains("steam://rungameid/"))
}

/// The folder of a program that was unpacked somewhere in the home folder.
fn own_folder(program: &Path, home: &Path) -> PathBuf {
    const INSIDE: [&str; 5] = ["bin", "usr", "lib", "sbin", "app"];
    let mut folder = program.parent().unwrap_or(program);
    while let (Some(name), Some(above)) = (folder.file_name(), folder.parent()) {
        if above == home || !INSIDE.iter().any(|inside| name == *inside) {
            break;
        }
        folder = above;
    }
    // Something in ~/bin or ~/.local/bin is a program by itself.
    let shared = [
        home.to_owned(),
        home.join("bin"),
        home.join(".local"),
        home.join(".local/bin"),
    ];
    if shared.iter().any(|other| other == folder) {
        return program.to_owned();
    }
    folder.to_owned()
}

/// The size of all versions that Snap keeps of some apps.
pub(crate) fn snap_sizes(place: &Path, wanted: impl Fn(&str) -> bool) -> (u64, u64) {
    let files = fs::read_dir(place).ok().into_iter().flatten().flatten();
    let sizes = files.filter_map(|entry| {
        let file = entry.file_name().into_string().ok()?;
        let (app, _) = file.strip_suffix(".snap")?.rsplit_once('_')?;
        wanted(app).then(|| files::look_at(&entry.path()).map_or(0, |look| look.disk()))
    });
    sizes.fold((0, 0), |(bytes, files), size| (bytes + size, files + 1))
}

/// Whether an app isn't there any more.
pub(crate) fn gone(removal: &Removal) -> bool {
    let missing = |path: &Path| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    match removal {
        Removal::Package(name) => !package_installed(name),
        Removal::Flatpak { user, id } => {
            let top = match (user, Folders::find()) {
                (false, _) => PathBuf::from("/var/lib/flatpak"),
                (true, Ok(folders)) => folders.data.join("flatpak"),
                (true, Err(_)) => return false,
            };
            missing(&top.join("app").join(id))
        }
        Removal::Snap(name) => ["/snap", "/var/lib/snapd/snap"]
            .iter()
            .all(|place| missing(&Path::new(place).join(name))),
        Removal::Game(_, file) | Removal::File(file, _) => missing(file),
    }
}

fn package_installed(name: &str) -> bool {
    if Path::new("/var/lib/dpkg/status").exists() {
        let state = old::answer("dpkg-query", &["-W", "-f=${db:Status-Status}", "--", name]);
        state.is_ok_and(|state| state.trim() == "installed")
    } else if Path::new("/var/lib/pacman/local").is_dir() {
        old::answer("pacman", &["-Q", "--", name]).is_ok()
    } else {
        old::answer("rpm", &["-q", "--", name]).is_ok()
    }
}

/// Take an app off. What belongs to the whole computer needs an administrator.
/// Steam only opens its own window for it.
pub(crate) fn uninstall(removal: &Removal) -> Result<(), Kept> {
    match removal {
        Removal::Package(name) => administrator::uninstall(name),
        Removal::Snap(name) => administrator::uninstall(&format!("{SNAP}{name}")),
        Removal::Flatpak { user: false, id }
            if !administrator::needs_no_password(FLATPAK_UNINSTALL) =>
        {
            administrator::uninstall(&format!("{FLATPAK}{id}"))
        }
        Removal::Flatpak { user, id } => {
            let flatpak = desktop::find_program("flatpak").ok_or(Kept::Failed)?;
            let mut command = Command::new(flatpak);
            let place = if *user { "--user" } else { "--system" };
            command.args(["uninstall", "--noninteractive", "-y", "--app", place, id]);
            old::finish(command, old::LONG)?;
            Ok(())
        }
        Removal::Game(number, _) => Ok(platform::steam_uninstall(*number)?),
        Removal::File(program, entry) => {
            platform::trash::put_path(program)?;
            let _ = platform::trash::put_path(entry);
            Ok(())
        }
    }
}

const SNAP: &str = "snap:";
const FLATPAK: &str = "flatpak:";
/// What Flatpak calls it when it asks whether an account may do this.
const FLATPAK_UNINSTALL: &str = "org.freedesktop.Flatpak.app-uninstall";

/// The same for the part with the rights of an administrator. It only takes
/// off what has an entry in the menu of this computer.
pub(crate) fn uninstall_here(name: &str) -> Result<(), Kept> {
    if let Some(name) = name.strip_prefix(SNAP) {
        let menu = entries_in(Path::new("/var/lib/snapd/desktop/applications"));
        let known = menu
            .iter()
            .any(|(id, _)| id.split_once('_').is_some_and(|(snap, _)| snap == name));
        return if known {
            old::remove_snap(name)
        } else {
            Err(Kept::Failed)
        };
    }
    if let Some(id) = name.strip_prefix(FLATPAK) {
        let known = fs::read_dir("/var/lib/flatpak/app")?
            .flatten()
            .any(|entry| entry.file_name() == *id);
        return if known {
            old::remove_flatpak(id)
        } else {
            Err(Kept::Failed)
        };
    }
    let menu: HashSet<_> = ["/usr/share/applications", "/usr/local/share/applications"]
        .iter()
        .flat_map(|menu| entries_in(Path::new(menu)))
        .map(|(_, path)| path)
        .collect();
    let packages = packages(&menu).ok_or(Kept::Failed)?;
    if packages.iter().any(|package| package.name == name) {
        old::remove_app(name)
    } else {
        Err(Kept::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn languages(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    const ENTRY: &str = "#!/usr/bin/env xdg-open\n[Desktop Entry]\nType=Application\n\
        Name=Text Editor\nName[de]=Texteditor\nName[de_CH]=Textbearbeitung\n\
        Exec=env GDK=x11 \"/opt/Text Editor/edit\" --new %U\nStartupWMClass=edit\n\
        [Desktop Action new]\nName=New Window\nExec=other\nNoDisplay=true\n";

    #[test]
    fn an_entry_is_read_in_the_language_of_the_desktop() {
        let read = |list: &[&str]| Entry::read(ENTRY, &languages(list)).unwrap();
        let entry = read(&[]);
        assert_eq!(entry.name, "Text Editor");
        assert_eq!(entry.program, "/opt/Text Editor/edit");
        assert_eq!((entry.class.as_str(), entry.hidden), ("edit", false));
        assert_eq!(read(&["de_AT", "de"]).name, "Texteditor");
        assert_eq!(read(&["de_CH", "de"]).name, "Textbearbeitung");
        assert_eq!(read(&["fr"]).name, "Text Editor");
        let hidden = ENTRY.replace("StartupWMClass=edit", "NoDisplay=true");
        assert!(Entry::read(&hidden, &[]).unwrap().hidden);
        for other in ["Link", "Directory"] {
            let other = ENTRY.replace("Type=Application", &format!("Type={other}"));
            assert!(Entry::read(&other, &[]).is_none());
        }
        assert!(Entry::read("Name=Loose\nType=Application", &[]).is_none());
    }

    #[test]
    fn a_command_has_its_program_first() {
        for (command, program) in [
            ("firefox %u", "firefox"),
            ("/usr/bin/env A=1 B=2 code --x", "code"),
            (r#""/opt/a b/c" "d e""#, "/opt/a b/c"),
            (r"/opt/a\ b/c d", "/opt/a b/c"),
            ("", ""),
        ] {
            assert_eq!(program_of(command), program, "{command}");
        }
        assert_eq!(words(r#"a "b c" "" d"#), ["a", "b c", "", "d"]);
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn the_main_folder_is_the_packages_own() {
        let package = |files: &[&str]| Package {
            files: without_folders(paths(files)),
            ..Default::default()
        };
        let program = Path::new("/usr/bin/edit");
        let edit = package(&[
            "/.",
            "/usr",
            "/usr/bin",
            "/usr/bin/edit",
            "/usr/lib/edit",
            "/usr/lib/edit/plugins",
            "/usr/lib/edit/plugins/a.so",
            "/usr/lib/edit/b.so",
            "/usr/share/edit/c",
            "/usr/share/locale/de/LC_MESSAGES/edit.mo",
            "/usr/share/doc/edit/copyright",
        ]);
        assert_eq!(main_folder(&edit, program), Path::new("/usr/lib/edit"));
        assert!(!edit.files.contains(&"/usr/lib/edit".into()));
        let chrome = package(&["/opt/google/chrome/chrome", "/opt/google/chrome/a/b"]);
        assert_eq!(main_folder(&chrome, program), Path::new("/opt/google"));
        let small = package(&["/usr/bin/edit", "/usr/share/doc/edit/copyright"]);
        assert_eq!(main_folder(&small, program), program);
    }

    #[test]
    fn rpm_lists_each_package_once() {
        let text = "\tgedit\t4096\n/usr/bin/gedit\n/usr/lib64/gedit\n/usr/lib64/gedit/a.so\n\
                    file /usr/share/applications/own.desktop is not owned by any package\n\
                    \tgedit\t4096\n/usr/bin/gedit\n\tvim\t77\n/usr/bin/vim\n";
        let found = rpm_packages(text);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].name.as_str(), found[0].bytes), ("gedit", 4096));
        assert_eq!(
            found[0].files,
            paths(&["/usr/bin/gedit", "/usr/lib64/gedit/a.so"])
        );
        assert_eq!(found[1].files, paths(&["/usr/bin/vim"]));
    }

    #[test]
    fn a_program_that_was_unpacked_has_a_folder() {
        let home = Path::new("/home/ann");
        for (program, folder) in [
            ("/home/ann/Apps/Blender/blender", "/home/ann/Apps/Blender"),
            ("/home/ann/Apps/Idea/bin/idea", "/home/ann/Apps/Idea"),
            ("/home/ann/.local/bin/tool", "/home/ann/.local/bin/tool"),
            ("/home/ann/bin/tool", "/home/ann/bin/tool"),
            ("/home/ann/tool", "/home/ann/tool"),
            ("/opt/Thing/thing", "/opt/Thing"),
        ] {
            assert_eq!(own_folder(Path::new(program), home), Path::new(folder));
        }
    }

    #[test]
    fn debian_and_arch_tell_which_package_a_menu_entry_is_from() {
        let root = crate::Core::tests_folder().join(format!("sc-apps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |name: &str, text: &str| {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let entry = "/usr/share/applications/edit.desktop";
        put(
            "dpkg/info/edit:amd64.list",
            &format!("/.\n/usr\n/usr/bin/edit\n{entry}\n"),
        );
        put("dpkg/info/other.list", "/.\n/usr/bin/other\n");
        put(
            "dpkg/status",
            "Package: other\nInstalled-Size: 9\n\nPackage: edit\nInstalled-Size: 12\n",
        );
        put(
            "arch/edit-1.2-3/files",
            "%FILES%\nusr/\nusr/bin/edit\nusr/share/applications/edit.desktop\n\n%BACKUP%\n",
        );
        put("arch/edit-1.2-3/desc", "%NAME%\nedit\n\n%SIZE%\n12288\n");
        let wanted = HashSet::from([PathBuf::from(entry)]);
        for found in [
            debian(&wanted, &root.join("dpkg")).unwrap(),
            arch(&wanted, &root.join("arch")).unwrap(),
        ] {
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].name.as_str(), found[0].bytes), ("edit", 12288));
            assert!(found[0].files.contains(&entry.into()));
            assert!(!found[0].files.contains(&"/usr".into()));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_something_in_the_menu_can_be_taken_off_as_an_administrator() {
        for name in [
            "bash",
            "no-such-package",
            "snap:core22",
            "snap:../x",
            "flatpak:org.example.Nothing",
            "flatpak:../app",
            "flatpak:",
            "",
        ] {
            assert_eq!(uninstall_here(name), Err(Kept::Failed), "{name}");
        }
    }
}
