//! Folders that an app left behind. Nothing here can tell for certain which
//! app a folder belongs to, so every name that could be of an installed one
//! keeps the folder off the list, and a review is always needed.
use super::*;

/// The names of everything that is installed.
#[derive(Default)]
pub(super) struct Installed {
    /// Apps with a window, and folders of programs. Part of such a name is
    /// enough to keep a folder.
    apps: HashSet<String>,
    /// Packages and commands. There are thousands of them, and many are
    /// ordinary words, so these have to match as a whole.
    others: HashSet<String>,
    /// Apps from Flatpak, and Snap apps.
    boxed: HashSet<String>,
    /// Some of the lists couldn't be read.
    partial: bool,
}

/// Whether a name is long enough to tell an app apart. Chinese and Japanese
/// ones can have two characters.
fn telling(name: &str, letters: usize) -> bool {
    let length = name.chars().count();
    length >= letters || (length >= 2 && !name.is_ascii())
}

fn norm(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Where the desktop finds the apps of its menu.
fn menus(loc: &Locations) -> Vec<PathBuf> {
    let data = &loc.usual().data;
    vec![
        "/usr/share/applications".into(),
        "/usr/local/share/applications".into(),
        "/var/lib/flatpak/exports/share/applications".into(),
        "/var/lib/snapd/desktop/applications".into(),
        data.join("applications"),
        data.join("flatpak/exports/share/applications"),
    ]
}

/// Where programs are, each in a folder or a file of its own.
fn programs(home: &Path) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = [
        "/usr/bin",
        "/usr/sbin",
        "/usr/local/bin",
        "/usr/games",
        "/usr/local/games",
    ]
    .map(PathBuf::from)
    .into();
    for place in [
        ".local/bin",
        "bin",
        "Applications",
        "AppImages",
        ".cargo/bin",
        "go/bin",
    ] {
        places.push(home.join(place));
    }
    places
}

impl Installed {
    pub(super) fn add_app(&mut self, label: &str) {
        let full = norm(label);
        if telling(&full, 3) {
            self.apps.insert(full);
        }
        for word in label.split(|c: char| !c.is_alphanumeric()) {
            let word = norm(word);
            if telling(&word, 4) && !ordinary(&word) {
                self.apps.insert(word);
            }
        }
    }

    fn add_other(&mut self, name: &str) {
        let name = norm(name);
        if name.chars().count() >= 3 {
            self.others.insert(name);
        }
    }

    /// An entry in the menu of the desktop.
    fn add_entry(&mut self, id: &str, text: &str) {
        // `org.gimp.GIMP` has the name of the app at the end.
        self.add_app(id.rsplit('.').next().unwrap_or(id));
        self.add_other(id);
        let mut first = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                if first {
                    break;
                }
                first = line == "[Desktop Entry]";
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim_end() {
                "Name" | "StartupWMClass" => self.add_app(value),
                "Exec" | "TryExec" => {
                    let program = value.trim().trim_start_matches('"');
                    let program = program.split(['"', ' ']).next().unwrap_or_default();
                    self.add_other(program.rsplit('/').next().unwrap_or_default());
                }
                _ => (),
            }
        }
    }

    pub(super) fn find(loc: &Locations, stop: &AtomicBool) -> Option<Self> {
        let mut all = Self::default();
        for menu in menus(loc) {
            all.read_menu(&menu, stop);
        }
        all.read_packages();
        for place in programs(loc.home()) {
            for name in names_in(&place) {
                all.add_other(name.split(".AppImage").next().unwrap_or_default());
            }
        }
        let data = &loc.usual().data;
        for place in [
            PathBuf::from("/opt"),
            "/usr/local/lib".into(),
            data.join("JetBrains/Toolbox/apps"),
        ] {
            for (name, _) in folders_in(&place) {
                all.add_app(&name);
            }
        }
        for place in [
            PathBuf::from("/var/lib/flatpak/app"),
            data.join("flatpak/app"),
            "/snap".into(),
            "/var/lib/snapd/snap".into(),
        ] {
            for (name, _) in folders_in(&place) {
                all.add_app(name.rsplit('.').next().unwrap_or(&name));
                all.boxed.insert(name);
            }
        }
        (!cancelled(stop)).then_some(all)
    }

    fn read_menu(&mut self, menu: &Path, stop: &AtomicBool) {
        for entry in fs::read_dir(menu).ok().into_iter().flatten().flatten() {
            if cancelled(stop) {
                return;
            }
            let path = entry.path();
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".desktop")) else {
                continue;
            };
            // Flatpak has links to its entries here.
            match fs::read(&path) {
                Ok(text) if text.len() <= 1 << 20 => {
                    self.add_entry(id, &String::from_utf8_lossy(&text));
                }
                _ => {
                    self.add_app(id.rsplit('.').next().unwrap_or(id));
                    self.partial = true;
                }
            }
        }
    }

    /// The list of packages of Debian, Fedora, openSUSE or Arch.
    fn read_packages(&mut self) {
        let mut found = false;
        if let Ok(list) = fs::read_to_string("/var/lib/dpkg/status") {
            debian_packages(&list, |name| self.add_other(name));
            found = true;
        }
        let arch = Path::new("/var/lib/pacman/local");
        if arch.is_dir() {
            for (name, _) in folders_in(arch) {
                // The version and the release follow after the name.
                let mut parts = name.rsplitn(3, '-').skip(2);
                self.add_other(parts.next().unwrap_or(&name));
            }
            found = true;
        }
        if ["/usr/lib/sysimage/rpm", "/var/lib/rpm"]
            .iter()
            .any(|place| Path::new(place).is_dir())
        {
            let list = super::old::answer("rpm", &["-qa", "--qf", "%{NAME}\\n"]);
            found |= list.is_ok();
            for name in list.unwrap_or_default().lines() {
                self.add_other(name);
            }
        }
        self.partial |= !found;
    }

    fn has(&self, folder: &str) -> bool {
        let name = norm(folder);
        let length = |text: &str| text.chars().count();
        // A command such as `vlc-cache-gen` tells that VLC is there.
        let related = |other: &String| {
            (length(&name) >= 4 && other.starts_with(&name))
                || (length(other) >= 5 && name.starts_with(other.as_str()))
        };
        self.others.contains(&name)
            || self.others.iter().any(related)
            || self
                .apps
                .iter()
                .any(|app| app.contains(&name) || (telling(app, 4) && name.contains(app.as_str())))
    }
}

/// Words in the names of many apps, which don't tell them apart.
fn ordinary(word: &str) -> bool {
    const WORDS: [&str; 34] = [
        "about",
        "application",
        "apps",
        "beta",
        "browser",
        "cache",
        "center",
        "client",
        "config",
        "configuration",
        "data",
        "desktop",
        "editor",
        "file",
        "files",
        "free",
        "game",
        "games",
        "gnome",
        "kde",
        "launcher",
        "linux",
        "manager",
        "media",
        "player",
        "preview",
        "qt",
        "settings",
        "share",
        "software",
        "studio",
        "system",
        "tool",
        "viewer",
    ];
    WORDS.contains(&word)
}

fn names_in(place: &Path) -> Vec<String> {
    let entries = fs::read_dir(place).ok().into_iter().flatten().flatten();
    let names = entries.map(|entry| entry.file_name().into_string());
    names.filter_map(Result::ok).collect()
}

/// The packages that are installed, from the list that dpkg keeps.
fn debian_packages(list: &str, mut add: impl FnMut(&str)) {
    for entry in list.split("\n\n") {
        let field = |name: &str| {
            let mut lines = entry.lines();
            lines
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        let installed = field("Status:").is_some_and(|state| state.ends_with(" installed"));
        if let Some(name) = field("Package:").filter(|_| installed) {
            add(name);
        }
    }
}

/// Folders that the desktop, a system service or several programs use, and
/// those with something that people can't get back.
fn shared_folder(name: &str) -> bool {
    const NEVER: [&str; 118] = [
        "akonadi",
        "AMD",
        "applications",
        "aurorae",
        "autostart",
        "backgrounds",
        "baloo",
        "bash",
        "bash-completion",
        "Bitcoin",
        "bitcoin",
        "bottles",
        "BraveSoftware",
        "cargo",
        "caja",
        "chromium",
        "cinnamon",
        "Code",
        "Code - OSS",
        "color",
        "color-schemes",
        "composer",
        "containers",
        "crash",
        "Cypress",
        "darktable",
        "dbus-1",
        "dconf",
        "deno",
        "desktop-directories",
        "docker",
        "dunst",
        "emacs",
        "environment.d",
        "epiphany",
        "evolution",
        "fcitx",
        "fcitx5",
        "fish",
        "flatpak",
        "fontconfig",
        "fonts",
        "gegl-0.4",
        "gem",
        "git",
        "gnome-boxes",
        "gnome-control-center",
        "gnome-session",
        "gnome-shell",
        "gnupg",
        "go",
        "go-build",
        "goa-1.0",
        "Google",
        "google-chrome",
        "gstreamer-1.0",
        "gtk-2.0",
        "gtk-3.0",
        "gtk-4.0",
        "gvfs-metadata",
        "hypr",
        "ibus",
        "ibus-table",
        "icc",
        "icons",
        "Insync",
        "Intel",
        "JetBrains",
        "kactivitymanagerd",
        "kde.org",
        "kdeconnect",
        "keepassxc",
        "keyrings",
        "klipper",
        "konsole",
        "Kvantum",
        "kwalletd",
        "kwin",
        "libvirt",
        "lxqt",
        "mesa_shader_cache",
        "mime",
        "mozilla",
        "multipass",
        "nautilus",
        "nemo",
        "npm",
        "nvidia",
        "nvim",
        "opera",
        "pip",
        "pipewire",
        "plasma",
        "plasmashell",
        "pnpm",
        "podman",
        "pulse",
        "python",
        "qalculate",
        "Qt",
        "qt5ct",
        "qt6ct",
        "recently-used",
        "remmina",
        "rustup",
        "sounds",
        "spaceclarity",
        "ssh",
        "Steam",
        "systemd",
        "themes",
        "thumbnails",
        "tracker",
        "tracker3",
        "Trash",
        "vivaldi",
        "webkitgtk",
        "xfce4",
    ];
    const STARTS: [&str; 8] = [
        ".",
        "gnome-",
        "kde",
        "org.gnome.",
        "org.kde.",
        "org.freedesktop.",
        "xdg-",
        "VirtualBox",
    ];
    known(name, &NEVER) || STARTS.iter().any(|start| name.starts_with(start))
}

fn excluded_leftover(name: &str, installed: &Installed) -> bool {
    // Some are only a folder that was unpacked, which no list has.
    const APPS: [&str; 20] = [
        "Android",
        "anaconda",
        "conda",
        "discord",
        "discordcanary",
        "discordptb",
        "Ethereum",
        "godot",
        "heroic",
        "lutris",
        "Monero",
        "obsidian",
        "PrismLauncher",
        "Signal",
        "Slack",
        "Spotify",
        "TelegramDesktop",
        "umu",
        "unity3d",
        "waydroid",
    ];
    norm(name).chars().count() < 4
        || shared_folder(name)
        || synced_folder(name)
        || known(name, &APPS)
        || installed.has(name)
}

impl Locations {
    /// Where apps make their folders. None of these can be the home folder, or
    /// have it inside.
    fn app_data(&self) -> impl Iterator<Item = &PathBuf> {
        let usual = self.usual();
        [&usual.config, &usual.data, &usual.cache, &self.state]
            .into_iter()
            .filter(|root| !underneath(&usual.home, root) && !part_of_system(root))
    }

    fn left_by(
        &self,
        apps: &[(usize, &[String])],
        installed: &Installed,
        stop: &AtomicBool,
    ) -> Vec<Left> {
        let mut found: Vec<Left> = Vec::new();
        let boxes = self.home().join(".var/app");
        for (app, names) in apps {
            for path in self.app_folders(names, installed, stop) {
                let parts = if path.parent() == Some(&boxes) {
                    // The box of an app from Flatpak has all its folders.
                    let inner = [".local/share", ".local/state", "config", "data"];
                    let inner = inner.iter().flat_map(|name| {
                        directories(&path.join(name), stop)
                            .into_iter()
                            .map(|folder| (folder, false))
                    });
                    let mut parts: Vec<_> = inner.collect();
                    parts.push((path.join("cache"), true));
                    parts
                } else {
                    let cache = path.starts_with(&self.usual().cache);
                    vec![(path, cache)]
                };
                for (path, cache) in parts {
                    if path.is_dir() && !found.iter().any(|left| left.path == path) {
                        let app = *app;
                        found.push(Left { app, path, cache });
                    }
                }
            }
        }
        found
    }

    /// Folders with one of these names, which belonged to an app that isn't
    /// installed any more.
    fn app_folders(
        &self,
        names: &[String],
        installed: &Installed,
        stop: &AtomicBool,
    ) -> Vec<PathBuf> {
        let mut wanted = HashSet::new();
        for name in names {
            // An app from Flatpak is called `org.gimp.GIMP` there.
            for part in [name.as_str(), name.rsplit('.').next().unwrap_or(name)] {
                let part = norm(part);
                if part.chars().count() >= 3 {
                    wanted.insert(part);
                }
            }
        }
        let home = self.home();
        let boxes = [home.join(".var/app"), home.join("snap")];
        let own = boxes
            .iter()
            .flat_map(|root| directories(root, stop))
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| {
                    names.iter().any(|app| app == name) && !installed.boxed.contains(name)
                })
            });
        let usual = self
            .app_data()
            .flat_map(|root| directories(root, stop))
            .filter(|path| {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    return false;
                };
                let known_as = norm(name);
                let last = norm(name.rsplit('.').next().unwrap_or(name));
                (wanted.contains(&known_as) || (name.contains('.') && wanted.contains(&last)))
                    && !installed.apps.contains(&known_as)
                    && !installed.others.contains(&known_as)
                    && !shared_folder(name)
                    && !name.to_lowercase().contains("browser")
            });
        // Many older apps have a folder such as `~/.audacity-data`.
        let hidden = directories(home, stop).into_iter().filter(|path| {
            let name = path.file_name().and_then(|name| name.to_str());
            let Some(name) = name.and_then(|name| name.strip_prefix('.')) else {
                return false;
            };
            let known_as = norm(name);
            wanted.contains(&known_as)
                && !installed.apps.contains(&known_as)
                && !installed.others.contains(&known_as)
                && !shared_folder(name)
        });
        own.chain(usual)
            .chain(hidden)
            .filter(|path| {
                trusted(path)
                    && !self
                        .personal
                        .iter()
                        .chain(&self.downloads)
                        .any(|other| overlap(path, other))
            })
            .collect()
    }
}

/// A folder that an app left behind.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Left {
    /// Which of the apps left it.
    pub(crate) app: usize,
    pub(crate) path: PathBuf,
    /// Everything in it is only there to save time.
    pub(crate) cache: bool,
}

/// The folders that apps with these names left behind, each of them once.
pub(crate) fn uninstalled_folders(
    apps: &[(usize, &[String])],
    stop: &AtomicBool,
) -> Option<Vec<Left>> {
    let loc = Locations::find().ok()?;
    let installed = Installed::find(&loc, stop)?;
    Some(loc.left_by(apps, &installed, stop))
}

impl Catalogue<'_> {
    pub(super) fn leftovers(&mut self, installed: &Installed) {
        // A list that couldn't be read doesn't make the others wrong. Keep
        // the uncertainty visible in the group and in the review identity. In
        // both cases only a complete, live file inventory can be selected.
        let group = if installed.partial || installed.apps.is_empty() {
            "Unverified app folders"
        } else {
            "Leftover app folders"
        };
        let loc = self.loc;
        let mut found = Vec::new();
        for root in loc.app_data() {
            for path in directories(root, self.stop) {
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && !excluded_leftover(name, installed)
                {
                    found.push((name.to_owned(), path));
                }
            }
        }
        // These have the name of the app that they are for.
        let home = loc.home();
        for (root, reader) in [(".var/app", "flatpak"), ("snap", "snap")] {
            if crate::Core::platform::desktop::find_program(reader).is_none() {
                continue;
            }
            for path in directories(&home.join(root), self.stop) {
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && !installed.boxed.contains(name)
                    && !name.starts_with('.')
                {
                    found.push((name.to_owned(), path));
                }
            }
        }
        found.retain(|(_, path)| {
            let own = loc.personal.iter().chain(&loc.downloads);
            !own.into_iter().any(|p| overlap(p, path))
        });
        let (names, paths): (Vec<_>, Vec<_>) = found.into_iter().unzip();
        let ages = look::old_trees(&paths, self.now, self.stop);
        for ((name, path), age) in names.into_iter().zip(paths).zip(ages) {
            let Some(days) = age else {
                continue;
            };
            let detail = format!("Last changed {days} days ago. Review for saved data.");
            self.add(
                group,
                &name,
                &detail,
                path,
                Action::Leftover,
                false,
                LEFTOVER_DAYS,
                LEFTOVER_BYTES,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::catalog::catalogue_fixtures::{age, catalogue, fixture};

    fn installed() -> Installed {
        let mut all = Installed::default();
        all.add_entry(
            "org.gimp.GIMP",
            "[Desktop Entry]\nName=GNU Image Manipulation Program\nExec=\"/usr/bin/gimp-3.0\" %U\n\
             [Desktop Action new]\nName=Unrelated",
        );
        all.add_app("Acme Editor");
        all.add_app("腾讯");
        for name in [
            "minetest-server",
            "find",
            "vlc-cache-gen",
            "qemu-system-x86_64",
        ] {
            all.add_other(name);
        }
        all
    }

    #[test]
    fn folder_names_are_conservative() {
        let installed = installed();
        for name in [
            "GIMP",
            "gimp",
            "Gimp 2",
            "ACME Editor 2",
            "acme",
            "腾讯游戏助手",
            "minetest",
            "vlc",
            "qemu",
            "gnome-maps",
            "org.kde.kate",
            ".hidden",
            "Trash",
            "SPACECLARITY",
            "abc",
            "Nextcloud",
            "unity3d",
        ] {
            assert!(excluded_leftover(name, &installed), "{name}");
        }
        for name in [
            "OldUnrecognisedApp",
            "supertuxkart",
            "pathfinder",
            "unrelated",
        ] {
            assert!(!excluded_leftover(name, &installed), "{name}");
        }
    }

    #[test]
    fn only_installed_packages_of_debian_are_read() {
        let list = "Package: vim\nStatus: install ok installed\nVersion: 9\n\n\
                    Package: old\nStatus: deinstall ok config-files\n\n\
                    Package: held\nStatus: hold ok installed\n";
        let mut names = Vec::new();
        debian_packages(list, |name| names.push(name.to_owned()));
        assert_eq!(names, ["vim", "held"]);
    }

    #[test]
    fn an_old_folder_without_an_app_is_offered() {
        let (_guard, loc) = fixture();
        let usual = loc.usual();
        for (root, name) in [
            (&usual.data, "supertuxkart"),
            (&usual.config, "gimp"),
            (&usual.cache, "recentapp"),
            (&usual.data, "smallapp"),
        ] {
            let folder = root.join(name);
            fs::create_dir_all(folder.join("deep")).unwrap();
            let file = fs::File::create(folder.join("deep/data")).unwrap();
            let bytes = if name == "smallapp" {
                5
            } else {
                LEFTOVER_BYTES as usize + 5
            };
            use std::os::unix::fs::FileExt;
            file.write_all_at(&vec![1; bytes], 0).unwrap();
            drop(file);
            if name != "recentapp" {
                age(&folder, 100);
            }
        }
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        c.leftovers(&installed());
        let found: Vec<_> = c
            .rules
            .iter()
            .map(|rule| (&*rule.label, &*rule.group))
            .collect();
        assert_eq!(found, [("supertuxkart", "Leftover app folders")]);
        let rule = &c.rules[0];
        assert!(rule.leftover_target() && !rule.default_selected && rule.requires_review());
        assert_eq!(
            rule.detail,
            "Last changed 100 days ago. Review for saved data."
        );
        // Without the names of all apps, nobody can be sure.
        let mut c = catalogue(&loc, &stop);
        c.leftovers(&Installed {
            partial: true,
            ..installed()
        });
        assert_eq!(c.rules[0].group, "Unverified app folders");
        assert!(c.rules[0].leftover_target());
    }

    fn expected_box(home: &Path) -> PathBuf {
        home.join(".var/app/org.example.Krita")
    }

    #[test]
    fn an_uninstalled_app_has_the_folders_with_its_names() {
        let (guard, loc) = fixture();
        let usual = loc.usual();
        for folder in [
            usual.config.join("Krita"),
            usual.data.join("krita"),
            usual.cache.join("org.kde.krita-thing"),
            usual.data.join("kritaplugins"),
            usual.config.join("gimp"),
            usual.config.join("pulse"),
            guard.0.join(".var/app/org.example.Krita/cache/x"),
            guard.0.join(".var/app/org.example.Krita/config/krita"),
            guard.0.join(".var/app/org.example.Other"),
            guard.0.join(".krita"),
            guard.0.join(".gimp"),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        let find = |names: &[&str], installed: &Installed| {
            let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
            let mut found = loc.app_folders(&names, installed, &AtomicBool::new(false));
            found.sort();
            found
        };
        let mut expected = vec![
            usual.config.join("Krita"),
            usual.data.join("krita"),
            guard.0.join(".var/app/org.example.Krita"),
            guard.0.join(".krita"),
        ];
        expected.sort();
        let mut all = installed();
        assert_eq!(find(&["Krita", "org.example.Krita"], &all), expected);
        let names = ["Krita".to_owned(), "org.example.Krita".to_owned()];
        let left = loc.left_by(&[(4, &names)], &all, &AtomicBool::new(false));
        let caches: Vec<_> = left.iter().filter(|left| left.cache).collect();
        assert_eq!(caches.len(), 1);
        assert_eq!(caches[0].path, expected_box(&guard.0).join("cache"));
        assert!(left.iter().all(|left| left.app == 4));
        let config = expected_box(&guard.0).join("config/krita");
        assert!(left.iter().any(|left| left.path == config));
        assert_eq!(left.len(), 5);
        // Another app with this name is there, or the desktop uses the folder.
        assert!(find(&["GIMP", "gimp", "pulse"], &all).is_empty());
        all.boxed.insert("org.example.Krita".into());
        all.add_other("krita");
        assert!(find(&["Krita", "org.example.Krita"], &all).is_empty());
    }
}
