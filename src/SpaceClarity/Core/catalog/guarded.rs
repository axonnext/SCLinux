//! What stays where it is when somebody chooses files and folders by hand:
//! Linux itself, this program, the folders of the person, places where drives
//! are mounted, and what Settings leaves out of scans.
use super::*;

/// What another system keeps at the top of its drive, in small letters.
const TOP: [&str; 23] = [
    "$recycle.bin",
    "boot",
    "bootmgr",
    "bootnxt",
    "config.msi",
    "documents and settings",
    "dumpstack.log",
    "dumpstack.log.tmp",
    "efi",
    "hiberfil.sys",
    "lost+found",
    "msocache",
    "pagefile.sys",
    "program files",
    "program files (x86)",
    "programdata",
    "recovery",
    "swap.img",
    "swapfile",
    "swapfile.sys",
    "system volume information",
    "windows",
    "windows.old",
];

/// Folders with these names belong to apps and games, in small letters.
const OWNED: [&str; 11] = [
    "appdata",
    "compatdata",
    "epic games",
    "flatpak",
    "games",
    "gog games",
    "heroic",
    "snap",
    "steamapps",
    "steamlibrary",
    "xboxgames",
];

/// Whether a folder at the top of a drive belongs to a system on it, such as
/// Windows.
pub(crate) fn of_a_system(name: &str) -> bool {
    TOP.contains(&&*name.to_lowercase()) || system_folder(name)
}

pub(crate) struct Guarded {
    /// Everything in these stays.
    whole: Vec<PathBuf>,
    /// What is in these can go, but not the folder itself.
    places: Vec<PathBuf>,
    /// Where drives are mounted.
    drives: Vec<PathBuf>,
}

impl Guarded {
    pub(crate) fn new() -> Self {
        let mut whole = Vec::new();
        let program = std::env::current_exe().and_then(|exe| exe.canonicalize());
        whole.extend(program.ok().and_then(|exe| Some(exe.parent()?.to_owned())));
        whole.extend(crate::Core::storage::app_dir().ok());
        let scope = crate::Core::storage::report_scope().unwrap_or_default();
        whole.extend(scope.left_out().folders().iter().cloned());
        let mut places = Vec::new();
        if let Ok(loc) = Locations::find() {
            places.extend(loc.own.iter().chain(&loc.personal).cloned());
            places.push(loc.state.clone());
            let usual = loc.usual();
            places
                .extend([&usual.home, &usual.cache, &usual.config, &usual.data].map(Clone::clone));
        }
        let drives = drives::mounts().into_iter().map(|mount| mount.place);
        Self::of(&whole, &places, &drives.collect::<Vec<_>>())
    }

    pub(crate) fn of(whole: &[PathBuf], places: &[PathBuf], drives: &[PathBuf]) -> Self {
        // An empty path would be in front of every other one.
        let some = |paths: &[PathBuf]| -> Vec<PathBuf> {
            let real = paths.iter().filter(|path| path.parent().is_some());
            real.cloned().collect()
        };
        Self {
            whole: some(whole),
            places: some(places),
            drives: some(drives),
        }
    }

    /// Whether this file or folder has to stay, or something in the folder.
    pub(crate) fn keep(&self, path: &str, folder: bool) -> bool {
        let path = Path::new(path);
        if !regular_absolute(path) || part_of_system(path) {
            return true;
        }
        let top = path.parent().is_some_and(|above| {
            above.parent().is_none() || self.drives.iter().any(|drive| drive == above)
        });
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if top && TOP.contains(&&*name.to_lowercase()) {
            return true;
        }
        // Something inside such a folder of another system.
        let foreign = self.drives.iter().any(|drive| {
            path.strip_prefix(drive).is_ok_and(|below| {
                let first = below.components().next();
                let first = first.map(|part| part.as_os_str().to_string_lossy().to_lowercase());
                first.is_some_and(|first| TOP.contains(&&*first))
            })
        });
        let inside = |place: &PathBuf| underneath(path, place);
        let around = |place: &PathBuf| underneath(place, path);
        foreign
            || self.whole.iter().any(inside)
            || (folder
                && self
                    .whole
                    .iter()
                    .chain(&self.places)
                    .chain(&self.drives)
                    .any(around))
    }
}

/// Whether an app or a game may need this.
pub(crate) fn owned(path: &str) -> bool {
    let hidden = |name: &str| name.len() > 1 && name.starts_with('.');
    path.split('/')
        .any(|name| hidden(name) || OWNED.contains(&&*name.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_programs_and_their_folders_stay() {
        let paths = |paths: &[&str]| -> Vec<PathBuf> { paths.iter().map(PathBuf::from).collect() };
        let guarded = Guarded::of(
            &paths(&["/mnt/data/apps/spaceclarity", ""]),
            &paths(&["/home/ann", "/home/ann/Documents", "/mnt/data/Photos"]),
            &paths(&["/", "/mnt/data", "/run/media/ann/USB"]),
        );
        for path in [
            "/",
            "",
            "relative",
            "/usr/bin/vim",
            "/var/log/syslog",
            "/etc",
            "/home",
            "/home/../etc/a",
            "/swapfile",
            "/run/user/1000/a",
            "/mnt/data/Windows/explorer.exe",
            "/mnt/data/PROGRAM FILES/a",
            "/mnt/data/lost+found",
            "/mnt/data/apps/spaceclarity/help.html",
        ] {
            assert!(guarded.keep(path, false), "{path}");
            assert!(guarded.keep(path, true), "{path}");
        }
        // The folders themselves stay, and so do the ones that they are in.
        for path in [
            "/home/ann",
            "/home/ann/Documents",
            "/mnt",
            "/mnt/data",
            "/mnt/data/Photos",
            "/mnt/data/apps",
            "/run/media/ann/USB",
        ] {
            assert!(guarded.keep(path, true), "{path}");
        }
        for path in [
            "/home/ann/Documents/Old",
            "/home/ann/documents",
            "/home/ann/.local/share/game",
            "/home/ann/usr",
            "/mnt/data/Photos/2019",
            "/mnt/data/Backup/Windows",
            "/mnt/data/apps/spaceclarity 2",
            "/run/media/ann/USB/Films",
            "/var/home/ann/Films",
            "/srv/films",
        ] {
            assert!(!guarded.keep(path, true), "{path}");
            assert!(!guarded.keep(path, false), "{path}");
        }
    }

    #[test]
    fn apps_and_games_are_known_by_the_folders_they_use() {
        for path in [
            "/home/ann/.config/tool/big.db",
            "/mnt/data/SteamLibrary/steamapps/common/Game/a.pak",
            "/home/ann/Games/a",
            "/home/ann/snap/vlc/a",
        ] {
            assert!(owned(path), "{path}");
        }
        for path in [
            "/home/ann/Videos/steamapps clip.mp4",
            "/home/ann/a.b",
            "./a",
        ] {
            assert!(!owned(path), "{path}");
        }
    }
}
