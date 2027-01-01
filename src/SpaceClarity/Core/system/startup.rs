//! What starts by itself: programs of the desktop, and services. An item is
//! turned off the way the desktop and systemd do it themselves. Programs stay
//! as they are, and turning an item on again brings everything back.
use super::{KeyFile, ask, program_at};
use crate::Core::{administrator, apps, platform::desktop::Folders, storage::switches};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Group {
    Programs,
    /// Services of this account.
    Own,
    /// Services of the whole computer.
    Services,
}

impl Group {
    pub(crate) const ALL: [Self; 3] = [Self::Programs, Self::Own, Self::Services];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Programs => "Programs",
            Self::Own => "Services of your account",
            Self::Services => "Services of the computer",
        }
    }

    pub(crate) fn note(self) -> &'static str {
        match self {
            Self::Programs => "Open when you sign in.",
            Self::Own => "Run in the background while you are signed in.",
            Self::Services => "Run in the background. Turned off, they only start when needed.",
        }
    }
}

/// How an item is found again.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Place {
    /// The name of its file in the startup folders.
    Program(String),
    Service {
        name: String,
        own: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub place: Place,
    pub name: String,
    /// What is run, as it is registered.
    pub command: String,
    /// The program isn't there any more.
    pub missing: bool,
    /// It starts for every account on the computer.
    pub everyone: bool,
    pub on: bool,
}

impl Item {
    pub(crate) fn group(&self) -> Group {
        match self.place {
            Place::Program(_) => Group::Programs,
            Place::Service { own: true, .. } => Group::Own,
            Place::Service { own: false, .. } => Group::Services,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Found {
    pub items: Vec<Item>,
    /// Where nothing could be read.
    pub gaps: Vec<Group>,
}

/// The items in the order in which they are listed.
fn sorted(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by_cached_key(|item| {
        let name = item.name.to_lowercase();
        (item.group(), name, item.place.clone())
    });
    items
}

const ENTRY: &str = "Desktop Entry";
/// Marks a file that only says that a program of the computer is off.
const COPY: &str = "X-SpaceClarity-Copy";
const ENABLED: &str = "X-GNOME-Autostart-enabled";

/// Where the programs that start with the desktop have their files: this
/// account's own folder, and those for everyone.
struct Startup {
    own: PathBuf,
    common: Vec<PathBuf>,
}

impl Startup {
    fn find() -> io::Result<Self> {
        let config = Folders::find()?.config;
        let common = env::var("XDG_CONFIG_DIRS").unwrap_or_default();
        let common = if common.is_empty() {
            "/etc/xdg"
        } else {
            &common
        };
        Ok(Self {
            own: config.join("autostart"),
            common: common
                .split(':')
                .filter(|folder| folder.starts_with('/'))
                .map(|folder| Path::new(folder).join("autostart"))
                .collect(),
        })
    }

    /// The file for everyone with this name. The first folder counts.
    fn common(&self, name: &str) -> Option<KeyFile> {
        let mut files = self.common.iter().map(|folder| folder.join(name));
        KeyFile::read(&files.find(|file| file.is_file())?).ok()
    }

    fn names(&self) -> io::Result<BTreeSet<String>> {
        let mut all = BTreeSet::new();
        for folder in self.common.iter().chain([&self.own]) {
            let list = match fs::read_dir(folder) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let names = list.flatten().map(|entry| entry.file_name().into_string());
            all.extend(names.flatten().filter(|name| name.ends_with(".desktop")));
        }
        Ok(all)
    }

    fn items(&self, desktop: &str, languages: &[String]) -> io::Result<Vec<Item>> {
        let mut items = Vec::new();
        for name in self.names()? {
            let own = KeyFile::read(&self.own.join(&name)).ok();
            let common = self.common(&name);
            let everyone = common.is_some();
            let Some(file) = own.or(common) else { continue };
            if let Some(item) = item(&name, &file, everyone, desktop, languages) {
                items.push(item);
            }
        }
        Ok(items)
    }

    /// Turn a program off, or on again.
    fn turn(&self, name: &str, on: bool) -> io::Result<()> {
        let path = self.own.join(name);
        if name.contains('/') || !name.ends_with(".desktop") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match KeyFile::read(&path) {
            Ok(mut file) => {
                let copy = file.is(ENTRY, COPY, true);
                if on && copy && self.common(name).is_some() {
                    // The file for everyone counts again.
                    return fs::remove_file(path);
                }
                if on {
                    file.set(ENTRY, "Hidden", None);
                    if file.is(ENTRY, ENABLED, false) {
                        file.set(ENTRY, ENABLED, None);
                    }
                } else {
                    file.set(ENTRY, "Hidden", Some("true"));
                }
                file.write(&path)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut file = self.common(name).ok_or(io::ErrorKind::NotFound)?;
                if on {
                    return Ok(());
                }
                file.set(ENTRY, "Hidden", Some("true"));
                file.set(ENTRY, COPY, Some("true"));
                file.write(&path)
            }
            Err(error) => Err(error),
        }
    }
}

/// A program that starts with this desktop, unless it is a part of the desktop
/// itself. Those say that they don't want to be shown.
fn item(
    name: &str,
    file: &KeyFile,
    everyone: bool,
    desktop: &str,
    languages: &[String],
) -> Option<Item> {
    let value = |key: &str| file.get(ENTRY, key).filter(|value| !value.is_empty());
    let listed = |key: &str| {
        let list = value(key)?;
        let ours = |name: &str| desktop.split(':').any(|own| own.eq_ignore_ascii_case(name));
        Some(list.split(';').filter(|name| !name.is_empty()).any(ours))
    };
    let part = ["X-GNOME-Autostart-Phase", "X-KDE-autostart-phase"]
        .iter()
        .any(|key| value(key).is_some());
    if file.is(ENTRY, "NoDisplay", true)
        || (everyone && part)
        || listed("OnlyShowIn") == Some(false)
        || listed("NotShowIn") == Some(true)
        // Without it, nobody could be asked for a password.
        || name.contains("authentication-agent")
    {
        return None;
    }
    let command = value("Exec")?;
    let entry = apps::Entry::read(&file.text(), languages)?;
    let wanted = value("TryExec").unwrap_or(&entry.program);
    let off = file.is(ENTRY, "Hidden", true) || file.is(ENTRY, ENABLED, false);
    Some(Item {
        place: Place::Program(name.to_owned()),
        missing: program_at(wanted).is_none(),
        name: entry.name,
        command: command.to_owned(),
        everyone,
        on: !off,
    })
}

/// Services that belong to the system or the desktop. Without them, the
/// computer could fail to start, go online or ask for a password.
fn vital(name: &str) -> bool {
    const STARTS: [&str; 42] = [
        "NetworkManager",
        "accounts-daemon",
        "alsa",
        "apparmor",
        "app-",
        "at-spi",
        "auditd",
        "autovt@",
        "chrony",
        "console-",
        "cron",
        "dbus",
        "display-manager",
        "firewalld",
        "gcr-",
        "gdm",
        "getty",
        "gnome-",
        "gpu-manager",
        "grub",
        "iptables",
        "irqbalance",
        "keyboard-",
        "lightdm",
        "lvm2",
        "netplan",
        "networkd",
        "nftables",
        "ostree",
        "pipewire",
        "plasma-",
        "polkit",
        "pulseaudio",
        "rpm-ostree",
        "rsyslog",
        "sddm",
        "setvtrgb",
        "ssh-agent",
        "systemd-",
        "ufw",
        "udisks",
        "wpa_supplicant",
    ];
    const NAMES: [&str; 18] = [
        "acpid",
        "crond",
        "dm-event",
        "dracut-shutdown",
        "finalrd",
        "iwd",
        "low-memory-monitor",
        "mdmonitor",
        "multipathd",
        "network-manager",
        "ntpd",
        "rtkit-daemon",
        "secureboot-db",
        "selinux-autorelabel-mark",
        "snapd.recovery-chooser-trigger",
        "switcheroo-control",
        "unattended-upgrades",
        "wireplumber",
    ];
    let name = name.strip_suffix(".service").unwrap_or(name);
    STARTS.iter().any(|start| name.starts_with(start))
        || NAMES.contains(&name)
        || name.contains('@')
        || name.contains("xdg-")
}

/// The state of each service that has a file, as `systemctl` lists them.
fn states(list: &str) -> BTreeMap<&str, &str> {
    let rows = list.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        Some((words.next()?, words.next()?))
    });
    rows.filter(|(name, _)| name.ends_with(".service"))
        .collect()
}

/// What `systemctl show` says about several services, with an empty line
/// between two of them.
fn about(text: &str) -> BTreeMap<String, (String, String)> {
    let mut all = BTreeMap::new();
    for block in text.split("\n\n") {
        let field = |name: &str| {
            let mut lines = block.lines();
            lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        };
        let Some(id) = field("Id") else { continue };
        let start = field("ExecStart").unwrap_or_default();
        let command = start
            .split_once("argv[]=")
            .and_then(|(_, rest)| rest.split_once(" ;"))
            .map_or("", |(command, _)| command);
        let title = field("Description").unwrap_or_default();
        all.insert(id.to_owned(), (title.to_owned(), command.to_owned()));
    }
    all
}

fn services(own: bool, off: &BTreeSet<String>) -> io::Result<Vec<Item>> {
    let scope: &[&str] = if own { &["--user"] } else { &[] };
    let systemctl = |args: &[&str]| ask("systemctl", &[scope, args].concat());
    let list = systemctl(&[
        "list-unit-files",
        "--type=service",
        "--no-legend",
        "--no-pager",
        "--plain",
        "--full",
    ])?;
    let states = states(&list);
    let shown: Vec<_> = states
        .iter()
        .filter(|(name, state)| !vital(name) && (**state == "enabled" || off.contains(**name)))
        .map(|(name, state)| (*name, *state == "enabled"))
        .collect();
    if shown.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "show",
        "--property=Id,Description,ExecStart",
        "--no-pager",
        "--",
    ];
    args.extend(shown.iter().map(|(name, _)| *name));
    let about = about(&systemctl(&args)?);
    let items = shown.into_iter().map(|(name, on)| {
        let plain = name.strip_suffix(".service").unwrap_or(name);
        let (title, command) = about.get(name).cloned().unwrap_or_default();
        let program = command.split(' ').next().unwrap_or_default();
        Item {
            place: Place::Service {
                name: name.to_owned(),
                own,
            },
            name: if title.is_empty() {
                plain.to_owned()
            } else {
                title
            },
            missing: program.starts_with('/') && !Path::new(program).exists(),
            command,
            everyone: !own,
            on,
        }
    });
    Ok(items.collect())
}

pub(crate) fn load() -> Found {
    let mut found = Found::default();
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let programs = Startup::find().and_then(|all| all.items(&desktop, &apps::languages()));
    // What was turned off here stays on the list.
    let off = switches::load().unwrap_or_default();
    let own = services(true, &off.own_services);
    let all = services(false, &off.services);
    for (group, items) in [
        (Group::Programs, programs),
        (Group::Own, own),
        (Group::Services, all),
    ] {
        match items {
            Ok(items) => found.items.extend(items),
            // Not every Linux has systemd.
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => found.gaps.push(group),
        }
    }
    found.items = sorted(found.items);
    found
}

/// Turn a service of this account off or on. Some are on for every account,
/// and have to be kept from starting for this one.
fn turn_own(name: &str, on: bool) -> io::Result<()> {
    let systemctl = |action: &str| ask("systemctl", &["--user", action, "--", name]);
    let enabled = || {
        let state = ask("systemctl", &["--user", "is-enabled", "--", name]);
        state.is_ok_and(|state| state.trim() == "enabled")
    };
    if on {
        systemctl("unmask")?;
        if !enabled() {
            systemctl("enable")?;
        }
    } else {
        systemctl("disable")?;
        if enabled() {
            systemctl("mask")?;
        }
    }
    Ok(())
}

/// The same for a service of the computer. Only the part with the rights of
/// an administrator gets here.
pub(crate) fn turn_here(name: &str, on: bool) -> io::Result<()> {
    let plain = |c: char| c.is_alphanumeric() || "-_.:\\".contains(c);
    if vital(name) || !name.ends_with(".service") || !name.chars().all(plain) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let action = if on { "enable" } else { "disable" };
    crate::Core::catalog::old::answer("systemctl", &[action, "--", name]).map(drop)
}

pub(crate) fn turn(item: &Item, on: bool) -> io::Result<()> {
    match &item.place {
        Place::Program(name) => Startup::find()?.turn(name, on),
        Place::Service { name, own } => {
            if *own {
                turn_own(name, on)?;
            } else {
                administrator::service(name, on)?;
            }
            switches::change(|off| {
                let list = if *own {
                    &mut off.own_services
                } else {
                    &mut off.services
                };
                if on {
                    list.remove(name);
                } else {
                    list.insert(name.clone());
                }
            })
        }
    }
}

/// Items for the demo, on a computer that doesn't exist.
pub(crate) fn demo() -> Found {
    let item = |place, name: &str, command: &str, everyone, on| Item {
        place,
        name: name.into(),
        command: command.into(),
        // What a leftover of an uninstalled program looks like.
        missing: name == "Scanner Helper",
        everyone,
        on,
    };
    let program = |name: &str| Place::Program(format!("{name}.desktop"));
    let service = |name: &str, own| Place::Service {
        name: format!("{name}.service"),
        own,
    };
    let items = vec![
        item(
            program("audio-panel"),
            "Audio Control Panel",
            "/opt/northwind-audio/panel --tray",
            true,
            true,
        ),
        item(
            program("cloud-drive"),
            "Cloud Drive",
            "/opt/cloud-drive/drive --background",
            false,
            true,
        ),
        item(
            program("lumen-chat"),
            "Lumen Chat",
            "/usr/bin/lumen-chat --start-minimized",
            false,
            true,
        ),
        item(
            program("field-journal"),
            "Field Journal",
            "/usr/bin/field-journal",
            false,
            false,
        ),
        item(
            program("orbit-browser"),
            "Orbit Browser",
            "/opt/orbit-browser/orbit --no-startup-window",
            false,
            false,
        ),
        item(
            program("com.example.PocketRadio"),
            "Pocket Radio",
            "flatpak run com.example.PocketRadio --tray",
            false,
            true,
        ),
        item(
            program("scanner-helper"),
            "Scanner Helper",
            "/opt/scanner/helper",
            true,
            true,
        ),
        item(program("steam"), "Steam", "steam -silent", false, true),
        item(
            service("orbit-sync", true),
            "Orbit Sync",
            "/opt/orbit-browser/sync --watch",
            false,
            true,
        ),
        item(
            service("studio-canvas-helper", true),
            "Studio Canvas Helper",
            "/opt/studio-canvas/helper",
            false,
            false,
        ),
        item(
            service("northwind-server", false),
            "Northwind Valley Game Server",
            "/opt/northwind-valley/server --port 27015",
            true,
            true,
        ),
        item(
            service("printer-monitor", false),
            "Printer Monitor",
            "/usr/sbin/printer-monitor --foreground",
            true,
            true,
        ),
    ];
    Found {
        items: sorted(items),
        gaps: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf, Startup);

    impl Fixture {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            let root = crate::Core::tests_folder().join(format!("sc-startup-{name}-{id}"));
            let _ = fs::remove_dir_all(&root);
            let startup = Startup {
                own: root.join("own"),
                common: vec![root.join("first"), root.join("second")],
            };
            for folder in startup.common.iter().chain([&startup.own]) {
                fs::create_dir_all(folder).unwrap();
            }
            Self(root, startup)
        }

        fn put(&self, place: &str, text: &str) {
            let text = format!("[Desktop Entry]\nType=Application\n{text}");
            fs::write(self.0.join(place), text).unwrap();
        }

        fn on(&self, name: &str) -> Option<bool> {
            let items = self.1.items("ubuntu:GNOME", &[]).unwrap();
            let place = Place::Program(name.to_owned());
            let item = items.into_iter().find(|item| item.place == place);
            item.map(|item| item.on)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_programs_for_this_desktop_are_listed() {
        let f = Fixture::new("list");
        for (place, more) in [
            ("first/a.desktop", ""),
            ("first/kde.desktop", "OnlyShowIn=KDE;\n"),
            ("first/gnome.desktop", "OnlyShowIn=XFCE;GNOME;\n"),
            ("first/not.desktop", "NotShowIn=GNOME;\n"),
            ("first/part.desktop", "NoDisplay=true\n"),
            ("first/phase.desktop", "X-GNOME-Autostart-Phase=Panel\n"),
            ("first/x-authentication-agent-1.desktop", ""),
            ("own/off.desktop", "X-GNOME-Autostart-enabled=false\n"),
            ("own/gone.desktop", "TryExec=/nowhere/program\n"),
            ("second/a.desktop", "Hidden=true\n"),
        ] {
            f.put(place, &format!("Name=One\nExec=/bin/sh -c x\n{more}"));
        }
        let items = f.1.items("ubuntu:GNOME", &[]).unwrap();
        let found: Vec<_> = items
            .iter()
            .map(|item| (&item.place, item.on, item.missing, item.everyone))
            .collect();
        let place = |name: &str| Place::Program(format!("{name}.desktop"));
        assert_eq!(
            found,
            [
                (&place("a"), true, false, true),
                (&place("gnome"), true, false, true),
                (&place("gone"), true, true, false),
                (&place("off"), false, false, false),
            ]
        );
        assert_eq!(items[0].command, "/bin/sh -c x");
    }

    #[test]
    fn a_program_of_the_computer_is_only_off_for_this_account() {
        let f = Fixture::new("turn");
        f.put("first/a.desktop", "Name=A\nExec=/bin/sh\n");
        f.1.turn("a.desktop", true).unwrap();
        assert!(!f.0.join("own/a.desktop").exists());
        f.1.turn("a.desktop", false).unwrap();
        assert_eq!(f.on("a.desktop"), Some(false));
        let common = fs::read_to_string(f.0.join("first/a.desktop")).unwrap();
        assert!(!common.contains("Hidden"));
        f.1.turn("a.desktop", true).unwrap();
        assert_eq!(f.on("a.desktop"), Some(true));
        // Nothing of it is left.
        assert!(!f.0.join("own/a.desktop").exists());
    }

    #[test]
    fn an_own_file_keeps_everything_else_in_it() {
        let f = Fixture::new("own");
        f.put("own/b.desktop", "Name=B\nExec=/bin/sh\nIcon=b\n");
        let before = fs::read_to_string(f.0.join("own/b.desktop")).unwrap();
        f.1.turn("b.desktop", false).unwrap();
        assert_eq!(f.on("b.desktop"), Some(false));
        f.1.turn("b.desktop", true).unwrap();
        let after = fs::read_to_string(f.0.join("own/b.desktop")).unwrap();
        assert_eq!(before, after);
        f.put(
            "own/c.desktop",
            "Name=C\nExec=/bin/sh\nX-GNOME-Autostart-enabled=false\n",
        );
        f.1.turn("c.desktop", true).unwrap();
        assert_eq!(f.on("c.desktop"), Some(true));
        for name in ["../x.desktop", "x.txt", "nothing.desktop"] {
            assert!(f.1.turn(name, false).is_err(), "{name}");
        }
    }

    #[test]
    fn systemd_says_what_each_service_is() {
        let list = "cups.service      enabled  enabled\nssh.service disabled enabled\n\
                    systemd-resolved.service enabled enabled\ngetty@.service enabled enabled\n\
                    a.socket enabled enabled\n";
        let found = states(list);
        assert_eq!(found["cups.service"], "enabled");
        assert_eq!(found.len(), 4);
        let shown: Vec<_> = found.keys().filter(|name| !vital(name)).collect();
        assert_eq!(shown, [&"cups.service", &"ssh.service"]);
        let text = "Id=cups.service\nDescription=CUPS Scheduler\nExecStart={ path=/usr/sbin/cupsd ; \
                    argv[]=/usr/sbin/cupsd -l ; ignore_errors=no ; pid=0 }\n\nDescription=None\n\n\
                    Id=ssh.service\nDescription=\n";
        let all = about(text);
        let cups = ("CUPS Scheduler".to_owned(), "/usr/sbin/cupsd -l".to_owned());
        assert_eq!(all["cups.service"], cups);
        assert_eq!(all["ssh.service"], (String::new(), String::new()));
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn nobody_turns_off_what_the_computer_needs() {
        for name in [
            "systemd-logind.service",
            "dbus.service",
            "gdm.service",
            "cups.socket",
            "a b.service",
            "--now.service",
        ] {
            assert!(turn_here(name, false).is_err(), "{name}");
        }
    }

    #[test]
    fn the_demo_shows_every_kind_of_item() {
        let found = demo();
        assert_eq!(sorted(found.items.clone()), found.items);
        for group in Group::ALL {
            let of_group = |item: &&Item| item.group() == group;
            let items: Vec<_> = found.items.iter().filter(of_group).collect();
            assert!(items.iter().any(|item| item.on), "{group:?}");
        }
        assert!(found.items.iter().any(|item| item.missing));
        assert!(found.items.iter().any(|item| !item.on));
    }
}
