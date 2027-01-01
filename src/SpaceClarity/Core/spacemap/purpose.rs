//! What a file is for. The system, programs and games have folders of their
//! own, and everything in there belongs to them. Anywhere else, the type of the
//! file decides. Only the path is looked at. A map can also come from Windows,
//! or be one of a drive that Windows is on.
use super::kinds::{Kind, kind_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum Purpose {
    Games,
    Videos,
    Photos,
    Music,
    Documents,
    Apps,
    System,
    Other,
}

impl Purpose {
    pub(crate) const ALL: [Self; 8] = [
        Self::Games,
        Self::Videos,
        Self::Photos,
        Self::Music,
        Self::Documents,
        Self::Apps,
        Self::System,
        Self::Other,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Games => "Games",
            Self::Videos => "Videos",
            Self::Photos => "Photos",
            Self::Music => "Music",
            Self::Documents => "Documents",
            Self::Apps => "Apps",
            Self::System => "System",
            Self::Other => "Other",
        }
    }

    /// What a file is for that isn't in a folder of the system, an app or a game.
    fn of_type(kind: Kind) -> Self {
        match kind {
            Kind::Game => Self::Games,
            Kind::Video => Self::Videos,
            Kind::Picture => Self::Photos,
            Kind::Music => Self::Music,
            Kind::Document => Self::Documents,
            Kind::Program => Self::Apps,
            Kind::System => Self::System,
            Kind::Archive
            | Kind::DiskImage
            | Kind::Development
            | Kind::Data
            | Kind::Temporary
            | Kind::Other => Self::Other,
        }
    }
}

/// Folders of a Linux system, from the top of its drive. What distributions
/// install is among them, whether it is the system itself or a program.
const SYSTEM: [&str; 15] = [
    "bin/",
    "boot/",
    "efi/",
    "etc/",
    "lib/",
    "lib32/",
    "lib64/",
    "libx32/",
    "lost+found/",
    "ostree/",
    "run/",
    "sbin/",
    "sysroot/",
    "usr/",
    "var/",
];

/// Folders of programs that come from elsewhere, and of services that keep
/// large files. The first one that fits counts, and it comes before the system.
const ADDED: [&str; 26] = [
    "opt/",
    "snap/",
    "nix/",
    "gnu/",
    "usr/local/",
    "usr/share/ollama/",
    "var/snap/",
    "var/lib/containerd/",
    "var/lib/containers/",
    "var/lib/docker/",
    "var/lib/flatpak/",
    "var/lib/incus/",
    "var/lib/jellyfin/",
    "var/lib/libvirt/",
    "var/lib/lxc/",
    "var/lib/lxd/",
    "var/lib/machines/",
    "var/lib/mongodb/",
    "var/lib/mysql/",
    "var/lib/ollama/",
    "var/lib/pgsql/",
    "var/lib/plexmediaserver/",
    "var/lib/postgresql/",
    "var/lib/snapd/",
    "var/lib/waydroid/",
    "var/opt/",
];

/// Folders beside those of the system whose files can be anyone's.
const ANYONE: [&str; 3] = ["var/tmp/", "var/www/", "var/games/"];

/// Where other drives are usually mounted, and how many folders deep.
const MOUNTED: [(&str, usize); 3] = [("/run/media/", 2), ("/media/", 2), ("/mnt/", 1)];

/// Folders of Windows, directly on a drive. Another Windows can be on any.
const WINDOWS: [&str; 14] = [
    "windows",
    "windows.old",
    "$windows.~bt",
    "$windows.~ws",
    "$winreagent",
    "$sysreset",
    "$getcurrent",
    "boot",
    "config.msi",
    "efi",
    "esd",
    "perflogs",
    "recovery",
    "system volume information",
];

/// Folders of programs, directly on a drive.
const PROGRAMS: [&str; 5] = [
    "program files",
    "program files (x86)",
    "program files (arm)",
    "programdata",
    "msocache",
];

/// Folders where apps keep their own files, wherever they are.
const APPS: [&str; 3] = ["appdata", "windowsapps", "wpsystem"];

/// Folders of launchers and games, wherever they are. The last ones are large
/// games that are usually among the programs.
const GAMES: [&str; 29] = [
    "games",
    "steamapps",
    "steamlibrary",
    "epic games",
    "xboxgames",
    "modifiablewindowsapps",
    "gog games",
    "ea games",
    "origin games",
    "riot games",
    "ubisoft games",
    "rockstar games",
    "amazon games",
    "my games",
    "saved games",
    ".minecraft",
    "battlestate games",
    "call of duty",
    "diablo iii",
    "diablo iv",
    "genshin impact",
    "hearthstone",
    "multimc",
    "overwatch",
    "prismlauncher",
    "roblox",
    "starcitizen",
    "starcraft ii",
    "world of warcraft",
];

/// Browsers and many other apps have small files of the same types as games.
const GAME_DATA: u64 = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    System,
    Games,
    Apps,
    /// Files that were deleted. What they were doesn't matter any more.
    Bin,
    Own,
}

fn known(names: &[&str], name: &str) -> bool {
    names.iter().any(|own| name.eq_ignore_ascii_case(own))
}

/// Whose folder a file is in.
fn place(path: &str) -> Place {
    if path.starts_with('/') {
        on_linux(path)
    } else {
        on_windows(path)
    }
}

/// The same for the path of a file on Linux.
fn on_linux(path: &str) -> Place {
    let mounted = MOUNTED.iter().find_map(|&(folder, levels)| {
        let mut rest = path.strip_prefix(folder)?;
        for _ in 0..levels {
            rest = rest.split_once('/').map_or("", |(_, rest)| rest);
        }
        Some(rest)
    });
    // From the top of its drive, without the file itself.
    let rest = mounted.unwrap_or_else(|| path.trim_start_matches('/'));
    let rest = &rest[..rest.rfind('/').map_or(0, |end| end + 1)];
    let within = |folders: &[&str]| folders.iter().any(|folder| rest.starts_with(folder));
    let (top, below) = rest.split_once('/').unwrap_or_default();
    let of_account = |rest: &str| rest.starts_with('.') || rest.starts_with("snap/");
    // On systems that are updated as a whole, accounts are in `/var/home`.
    let account = rest
        .strip_prefix("var/")
        .unwrap_or(rest)
        .strip_prefix("home/");
    let account = account.or_else(|| top.eq_ignore_ascii_case("users").then_some(below));
    let mut found = if let Some(account) = account {
        let own = account.split_once('/').map_or("", |(_, rest)| rest);
        if of_account(own) {
            Place::Apps
        } else {
            Place::Own
        }
    } else if rest.strip_prefix("root/").is_some_and(of_account) || within(&ADDED) {
        Place::Apps
    } else if within(&ANYONE) {
        Place::Own
    } else if within(&SYSTEM) || (mounted.is_some() && known(&WINDOWS, top)) {
        Place::System
    } else if mounted.is_some() && known(&PROGRAMS, top) {
        Place::Apps
    } else {
        Place::Own
    };
    let mut last = "";
    for name in rest.split('/') {
        if known(&GAMES, name) {
            return Place::Games;
        }
        let deleted = (last == "share" && name == "Trash") || name.starts_with(".Trash");
        if deleted || name.eq_ignore_ascii_case("$recycle.bin") {
            return Place::Bin;
        }
        if found == Place::Own && known(&APPS, name) {
            found = Place::Apps;
        }
        last = name;
    }
    found
}

/// The same for the path of a file on Windows.
fn on_windows(path: &str) -> Place {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut folders = path.split(['\\', '/']).filter(|name| !name.is_empty());
    // The last one is the file itself.
    folders.next_back();
    let drive = path.as_bytes().get(1) == Some(&b':');
    if drive {
        folders.next();
    }
    let mut found = Place::Own;
    let mut accounts = false;
    for (depth, name) in folders.enumerate() {
        if depth == 0 && drive {
            if known(&WINDOWS, name) {
                return Place::System;
            }
            if name.eq_ignore_ascii_case("$recycle.bin") {
                return Place::Bin;
            }
            if known(&PROGRAMS, name) {
                found = Place::Apps;
                continue;
            }
            accounts = name.eq_ignore_ascii_case("users");
        }
        // A game is often in the folder of an app, such as Steam's.
        if known(&GAMES, name) {
            return Place::Games;
        }
        // Many tools have a folder like `.nuget` beside the account's own ones.
        if known(&APPS, name) || (accounts && depth == 2 && name.starts_with('.')) {
            found = Place::Apps;
        }
    }
    found
}

/// What a file of this type is for.
pub(super) fn purpose(path: &str, bytes: u64, kind: Kind) -> Purpose {
    if kind == Kind::System {
        return Purpose::System;
    }
    match place(path) {
        Place::System => Purpose::System,
        Place::Games => Purpose::Games,
        Place::Apps if kind == Kind::Game && bytes >= GAME_DATA => Purpose::Games,
        Place::Apps => Purpose::Apps,
        Place::Bin => Purpose::Other,
        Place::Own => Purpose::of_type(kind),
    }
}

/// What a single file on the drive or in the folder `root` is for.
pub(crate) fn purpose_of(root: &str, path: &str, bytes: u64) -> Purpose {
    purpose(path, bytes, kind_of(root, path, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_comes_before_the_type() {
        for (path, bytes, expected) in [
            (r"C:\Users\Me\Videos\Trip.mp4", 9, Purpose::Videos),
            (r"C:\Users\Me\Pictures\Lake.HEIC", 9, Purpose::Photos),
            (r"D:\Music\Song.flac", 9, Purpose::Music),
            (r"D:\Work\Plan.docx", 9, Purpose::Documents),
            (r"C:\Users\Me\Downloads\Setup.exe", 9, Purpose::Apps),
            (r"C:\Users\Me\Downloads\Archive.zip", 9, Purpose::Other),
            (r"C:\Users\Me\Projects\tool\main.rs", 9, Purpose::Other),
            (r"C:\Windows\Media\Alarm01.wav", 9, Purpose::System),
            (r"c:/windows/Web/Wallpaper/img0.jpg", 9, Purpose::System),
            (r"D:\Windows.old\Users\Me\Trip.mp4", 9, Purpose::System),
            (r"C:\pagefile.sys", 9, Purpose::System),
            (r"C:\Program Files\Editor\sample.mp4", 9, Purpose::Apps),
            (r"C:\ProgramData\Tool\manual.pdf", 9, Purpose::Apps),
            (
                r"C:\Users\Me\AppData\Local\Chat\image.png",
                9,
                Purpose::Apps,
            ),
            (r"C:\Program Files (x86)\Steam\steam.exe", 9, Purpose::Apps),
            (
                r"C:\Program Files (x86)\Steam\steamapps\common\Race\race.exe",
                9,
                Purpose::Games,
            ),
            (r"E:\XboxGames\Race\Content\intro.mp4", 9, Purpose::Games),
            (r"C:\Program Files\Epic Games\a.dll", 9, Purpose::Games),
            (
                r"C:\Users\Me\AppData\Roaming\.minecraft\saves\level.dat",
                9,
                Purpose::Games,
            ),
            (r"C:\Users\Me\Saved Games\slot1.sav", 9, Purpose::Games),
            (
                r"C:\Program Files (x86)\World of Warcraft\Data\data.001",
                9,
                Purpose::Games,
            ),
            (
                r"C:\Users\Me\.ollama\models\blobs\sha256-1a2b",
                9,
                Purpose::Apps,
            ),
            (r"C:\Users\Me\Code\tool\.git\1.pack", 9, Purpose::Other),
            (r"D:\Backup\.hidden\Trip.mp4", 9, Purpose::Videos),
            (r"E:\Old disk\level.vpk", 9, Purpose::Games),
            (r"C:\$Recycle.Bin\S-1-5\$RA1B2C3.mp4", 9, Purpose::Other),
            (r"\\?\C:\Windows\explorer.exe", 9, Purpose::System),
            // Only directly on the drive, these belong to Windows.
            (r"D:\Backup\Windows\Trip.mp4", 9, Purpose::Videos),
            (r"D:\Backup\Recovery\Plan.pdf", 9, Purpose::Documents),
            // A file isn't a folder, whatever its name is.
            (r"D:\Games", 9, Purpose::Other),
            ("", 9, Purpose::Other),
        ] {
            assert_eq!(purpose_of(r"C:\", path, bytes), expected, "{path}");
        }
        // Browsers have small files of this type, and games have large ones.
        let pack = r"C:\Program Files\Something\resources.pak";
        assert_eq!(purpose_of(r"C:\", pack, GAME_DATA - 1), Purpose::Apps);
        assert_eq!(purpose_of(r"C:\", pack, GAME_DATA), Purpose::Games);
    }

    #[test]
    fn linux_has_other_folders() {
        for (path, expected) in [
            ("/home/me/Trip.mp4", Purpose::Videos),
            ("/home/me/Pictures/Lake.heic", Purpose::Photos),
            ("/home/me/Downloads/app_1.2_amd64.deb", Purpose::Apps),
            ("/home/me/Downloads/Archive.zip", Purpose::Other),
            ("/home/me/Projects/tool/.git/1.pack", Purpose::Other),
            ("/home/me/.config/editor/sample.mp4", Purpose::Apps),
            ("/home/me/.cache/thumbnails/large/1a.png", Purpose::Apps),
            (
                "/home/me/.var/app/org.videolan.VLC/data/a.txt",
                Purpose::Apps,
            ),
            ("/home/me/snap/firefox/common/a.mp4", Purpose::Apps),
            ("/home/me/.bashrc", Purpose::Other),
            ("/home/me/.ollama/models/blobs/sha256-1a2b", Purpose::Apps),
            (
                "/home/me/.local/share/Steam/ubuntu12_32/steam",
                Purpose::Apps,
            ),
            (
                "/home/me/.local/share/Steam/steamapps/common/Race/race",
                Purpose::Games,
            ),
            (
                "/home/me/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/a",
                Purpose::Games,
            ),
            (
                "/home/me/.local/share/PrismLauncher/instances/One/level.dat",
                Purpose::Games,
            ),
            ("/home/me/.minecraft/saves/level.dat", Purpose::Games),
            ("/home/me/Games/Heroic/Race/intro.mp4", Purpose::Games),
            ("/home/me/.local/share/Trash/files/Trip.mp4", Purpose::Other),
            ("/mnt/data/.Trash-1000/files/Trip.mp4", Purpose::Other),
            ("/var/home/me/Videos/Trip.mp4", Purpose::Videos),
            ("/var/home/me/.cache/a", Purpose::Apps),
            ("/root/.cache/a", Purpose::Apps),
            ("/root/Trip.mp4", Purpose::Videos),
            ("/usr/bin/bash", Purpose::System),
            ("/usr/share/backgrounds/lake.jpg", Purpose::System),
            ("/usr/games/solitaire", Purpose::Games),
            ("/usr/share/games/race/track.png", Purpose::Games),
            ("/usr/local/bin/tool", Purpose::Apps),
            (
                "/usr/share/ollama/.ollama/models/blobs/sha256-1a2b",
                Purpose::Apps,
            ),
            ("/opt/Chat/chat", Purpose::Apps),
            ("/var/lib/flatpak/app/org.videolan.VLC/a.mp4", Purpose::Apps),
            ("/var/lib/snapd/snaps/firefox_1.snap", Purpose::Apps),
            (
                "/var/lib/docker/overlay2/1a/diff/usr/bin/bash",
                Purpose::Apps,
            ),
            ("/var/lib/dpkg/status", Purpose::System),
            ("/var/log/journal/1a2b/system.journal", Purpose::System),
            ("/var/cache/apt/archives/a.deb", Purpose::System),
            ("/var/www/html/intro.mp4", Purpose::Videos),
            ("/boot/vmlinuz-6.8.0-45-generic", Purpose::System),
            ("/swapfile", Purpose::System),
            ("/tmp/Trip.mp4", Purpose::Videos),
            ("/srv/media/Trip.mp4", Purpose::Videos),
            // Another drive can have a system of its own.
            ("/mnt/data/Videos/Trip.mp4", Purpose::Videos),
            ("/mnt/old/usr/lib/libc.so.6", Purpose::System),
            ("/media/me/Old disk/home/me/.cache/a", Purpose::Apps),
            ("/media/me/Windows/Windows/System32/a.dll", Purpose::System),
            (
                "/run/media/me/OS/Program Files/Editor/sample.mp4",
                Purpose::Apps,
            ),
            (
                "/run/media/me/OS/Users/Me/AppData/Local/a.png",
                Purpose::Apps,
            ),
            ("/run/media/me/OS/Users/Me/.nuget/a.png", Purpose::Apps),
            ("/run/media/me/OS/Users/Me/Videos/Trip.mp4", Purpose::Videos),
            ("/mnt/c/$Recycle.Bin/S-1-5/$RA1B2C3.mp4", Purpose::Other),
            ("/mnt/data/Backup/usr/Trip.mp4", Purpose::Videos),
            ("/Trip.mp4", Purpose::Videos),
            ("/mnt/Trip.mp4", Purpose::Videos),
            ("/", Purpose::Other),
        ] {
            assert_eq!(purpose_of("/", path, 9), expected, "{path}");
        }
        let pack = "/opt/Something/resources.pak";
        assert_eq!(purpose_of("/", pack, GAME_DATA - 1), Purpose::Apps);
        assert_eq!(purpose_of("/", pack, GAME_DATA), Purpose::Games);
    }

    #[test]
    fn purposes_are_listed_in_the_order_of_their_numbers() {
        for (number, purpose) in Purpose::ALL.into_iter().enumerate() {
            assert_eq!(purpose as usize, number);
        }
        for names in [&WINDOWS[..], &PROGRAMS, &APPS, &GAMES] {
            assert!(names.iter().all(|name| *name == name.to_lowercase()));
        }
        for folders in [&SYSTEM[..], &ADDED, &ANYONE] {
            assert!(
                folders
                    .iter()
                    .all(|folder| folder.ends_with('/') && !folder.starts_with('/'))
            );
        }
    }
}
