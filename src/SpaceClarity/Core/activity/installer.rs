//! The installer that was chosen for Installs. A package goes to the package
//! manager, which needs the password. Every other one is a program, and starts
//! with the rights of the account.
use super::{SetupOutcome, check};
use crate::Core::{
    administrator,
    localise::t,
    platform::{desktop, files},
};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    time::Duration,
};

/// Who installs a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Debian,
    Rpm,
    Arch,
    Flatpak,
    /// It installs something by itself.
    Program,
    Script,
}

impl Kind {
    /// Its name and its beginning have to say the same.
    fn named(path: &Path, start: &[u8]) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        let ends = |endings: &[&str]| endings.iter().any(|ending| name.ends_with(ending));
        let contains = |text: &[u8]| start.windows(text.len()).any(|part| part == text);
        if ends(&[".deb"]) {
            return start
                .starts_with(b"!<arch>\ndebian")
                .then_some(Self::Debian);
        }
        if ends(&[".rpm"]) {
            return start
                .starts_with(&[0xed, 0xab, 0xee, 0xdb])
                .then_some(Self::Rpm);
        }
        if ends(&[".pkg.tar.zst", ".pkg.tar.xz", ".pkg.tar.gz"]) {
            let packed: [&[u8]; 3] = [&[0x28, 0xb5, 0x2f, 0xfd], b"\xfd7zXZ", &[0x1f, 0x8b]];
            return packed
                .iter()
                .any(|sign| start.starts_with(sign))
                .then_some(Self::Arch);
        }
        if ends(&[".flatpakref"]) {
            return contains(b"[Flatpak Ref]").then_some(Self::Flatpak);
        }
        if ends(&[".flatpak"]) {
            return start.starts_with(b"flatpak\0").then_some(Self::Flatpak);
        }
        if ends(&[".run", ".bundle", ".bin", ".sh"]) {
            if start.starts_with(b"\x7fELF") {
                return Some(Self::Program);
            }
            return start.starts_with(b"#!").then_some(Self::Script);
        }
        None
    }

    pub(crate) fn of(path: &Path) -> io::Result<Self> {
        let mut start = Vec::new();
        File::open(path)?.take(4096).read_to_end(&mut start)?;
        Self::named(path, &start).ok_or_else(unknown)
    }

    /// The programs that can install it, the best one first.
    pub(crate) fn managers(self) -> &'static [&'static str] {
        match self {
            Self::Debian => &["apt-get"],
            Self::Rpm => &["dnf5", "dnf", "zypper"],
            Self::Arch => &["pacman"],
            Self::Flatpak => &["flatpak"],
            Self::Program | Self::Script => &[],
        }
    }
}

fn unknown() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        t("Choose a package for this distribution, a Flatpak or an installer that ends with .run."),
    )
}

/// What tells a file from another one, and from itself with other contents.
fn stamp(path: &Path) -> io::Result<[u64; 7]> {
    let meta = fs::symlink_metadata(path)?;
    let times = [
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    ];
    let [a, b, c, d] = times.map(i64::cast_unsigned);
    Ok([meta.dev(), meta.ino(), meta.len(), a, b, c, d])
}

/// A file that was chosen in the desktop's own dialog, and how it was then.
#[derive(Clone, Debug)]
pub(crate) struct Installer {
    path: PathBuf,
    kind: Kind,
    stamp: [u64; 7],
}

impl Installer {
    pub(crate) fn select(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        if path.to_str().is_none() || !path.is_file() {
            return Err(unknown());
        }
        let kind = Kind::of(&path)?;
        let managers = kind.managers();
        let usable = managers.is_empty()
            || managers
                .iter()
                .any(|name| desktop::find_program(name).is_some());
        if !usable {
            return Err(io::Error::other(t(
                "This package is for another Linux distribution.",
            )));
        }
        if kind == Kind::Program && !files::runs(&path) {
            return Err(io::Error::other(t(
                "This file can’t run as a program yet. Allow that in its properties first.",
            )));
        }
        let stamp = stamp(&path)?;
        Ok(Self { path, kind, stamp })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Install it and wait until that is over.
    pub(crate) fn launch(&self, cancel: &AtomicBool) -> io::Result<SetupOutcome> {
        if stamp(&self.path)? != self.stamp {
            return Err(io::Error::other(t(
                "The installer changed after you chose it. Choose it again.",
            )));
        }
        check(cancel)?;
        let command = match self.kind {
            Kind::Debian | Kind::Rpm | Kind::Arch | Kind::Flatpak => {
                return Ok(match administrator::install(&self.path)? {
                    Some(code) => SetupOutcome::Exited(code),
                    None => SetupOutcome::Incomplete,
                });
            }
            Kind::Program => Command::new(&self.path),
            Kind::Script => {
                let mut command = Command::new("/bin/sh");
                command.arg(&self.path);
                command
            }
        };
        wait(command, cancel)
    }
}

/// Start a program on its own, so that it stays if nobody waits any more.
fn wait(mut command: Command, cancel: &AtomicBool) -> io::Result<SetupOutcome> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            let code = status.code().and_then(|code| u32::try_from(code).ok());
            return Ok(code.map_or(SetupOutcome::Incomplete, SetupOutcome::Exited));
        }
        check(cancel)?;
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_name_and_the_beginning_of_a_file_have_to_agree() {
        let kind = |name: &str, start: &[u8]| Kind::named(Path::new(name), start);
        let deb = b"!<arch>\ndebian-binary   1410122664  0     0     100644  4";
        assert_eq!(kind("/a/App_1.2_amd64.DEB", deb), Some(Kind::Debian));
        assert_eq!(kind("/a/app.rpm", deb), None);
        assert_eq!(
            kind("/a/app.rpm", &[0xed, 0xab, 0xee, 0xdb, 3]),
            Some(Kind::Rpm)
        );
        assert_eq!(
            kind("/a/app.pkg.tar.zst", &[0x28, 0xb5, 0x2f, 0xfd]),
            Some(Kind::Arch)
        );
        assert_eq!(kind("/a/app.tar.zst", &[0x28, 0xb5, 0x2f, 0xfd]), None);
        let reference = b"[Flatpak Ref]\nName=org.videolan.VLC\n";
        assert_eq!(kind("/a/app.flatpakref", reference), Some(Kind::Flatpak));
        assert_eq!(kind("/a/app.flatpakref", b"[Other]\n"), None);
        assert_eq!(
            kind("/a/app.flatpak", b"flatpak\0\x01\0\x89\xe5"),
            Some(Kind::Flatpak)
        );
        assert_eq!(kind("/a/app.run", b"\x7fELF\x02"), Some(Kind::Program));
        assert_eq!(kind("/a/app.run", b"#!/bin/sh\n"), Some(Kind::Script));
        assert_eq!(kind("/a/app.run", b"text"), None);
        assert_eq!(kind("/a/app.exe", b"MZ"), None);
        assert_eq!(kind("/a/app", b"\x7fELF"), None);
    }

    #[test]
    fn an_installer_runs_as_it_was_chosen() {
        let folder =
            crate::Core::tests_folder().join(format!("sc-installer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let go = AtomicBool::new(false);
        let file = folder.join("app one.run");
        for (code, text) in [(0, "exit 0"), (3, "exit 3")] {
            fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
            let chosen = Installer::select(&file).unwrap();
            assert_eq!((chosen.path(), chosen.kind), (file.as_path(), Kind::Script));
            assert_eq!(chosen.launch(&go).unwrap(), SetupOutcome::Exited(code));
            // Something else took its place.
            fs::write(&file, "#!/bin/sh\nexit 0 # other\n").unwrap();
            assert!(chosen.launch(&go).is_err());
        }
        // A program needs the permission to run.
        fs::copy("/bin/true", &file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Installer::select(&file).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let chosen = Installer::select(&file).unwrap();
        assert_eq!(chosen.launch(&go).unwrap(), SetupOutcome::Exited(0));
        assert!(chosen.launch(&AtomicBool::new(true)).is_err());
        fs::write(folder.join("notes.txt"), "text").unwrap();
        assert!(Installer::select(&folder.join("notes.txt")).is_err());
        assert!(Installer::select(&folder).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn nobody_has_to_wait_for_an_installer() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let mut command = Command::new("/bin/sleep");
        command.arg("5");
        let other = stop.clone();
        let started = std::time::Instant::now();
        let waiting = std::thread::spawn(move || wait(command, &other));
        std::thread::sleep(Duration::from_millis(150));
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(waiting.join().unwrap().is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
