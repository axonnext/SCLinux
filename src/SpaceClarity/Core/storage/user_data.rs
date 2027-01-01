//! The two folders of this account, where the desktop wants them: one for the
//! settings, `~/.config/spaceclarity`, and one for everything else,
//! `~/.local/share/spaceclarity`. Nobody else can look into them.
use super::*;
use crate::Core::platform::{files, owner};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

pub(super) const EXAMPLE: &str = include_str!("../../../../demo-sample_report.axn2");
pub(super) fn report_name(name: &OsStr) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("axn2"))
        && !name.eq_ignore_ascii_case(SAMPLE_NAME)
        && !STATE_DOCUMENTS.iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// A CLI file name can specify the managed directory explicitly, but never
/// changes where the application puts documents or names a state file.
pub(super) fn destination(dir: &Path, path: &Path) -> io::Result<PathBuf> {
    checked_destination(dir, path, false)
}

pub(super) fn text_destination(dir: &Path, path: &Path) -> io::Result<PathBuf> {
    checked_destination(dir, path, true)
}

fn checked_destination(dir: &Path, path: &Path, text: bool) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .filter(|n| {
            if text {
                Path::new(n)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                    && !n.eq_ignore_ascii_case("ThirdParty.txt")
                    && !n.eq_ignore_ascii_case("SHA256SUMS.txt")
            } else {
                report_name(n)
            }
        })
        .ok_or_else(|| {
            invalid(if text {
                "Choose a new .txt report name."
            } else {
                "Choose a new .axn2 report name."
            })
        })?;
    if path
        .parent()
        .is_some_and(|p| !p.as_os_str().is_empty() && p != dir)
    {
        return Err(invalid(format!(
            "Use a file name or a path inside {}",
            dir.display()
        )));
    }
    let result = dir.join(name);
    if !crate::Core::engine::fs_guard::regular_absolute(&result)
        || name.to_string_lossy().contains(['/', '\\'])
    {
        return Err(invalid("Invalid report name."));
    }
    Ok(result)
}

const FOLDER: &str = "spaceclarity";

#[cfg(not(test))]
fn base() -> io::Result<(PathBuf, PathBuf)> {
    let folders = crate::Core::platform::desktop::Folders::find()?;
    Ok((folders.config, folders.data))
}

/// Tests have folders of their own, apart from real data and from the tests
/// that run at the same time in other processes.
#[cfg(test)]
fn base() -> io::Result<(PathBuf, PathBuf)> {
    static FIXTURE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let root = FIXTURE.get_or_init(|| {
        loop {
            let stamp = SERIAL.fetch_add(1, Ordering::Relaxed);
            let name = format!("spaceclarity-test-account-{}-{stamp}", std::process::id());
            let path = crate::Core::tests_folder().join(name);
            match fs::create_dir(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result.unwrap(),
            }
            break path;
        }
    });
    Ok((root.join("config"), root.join("data")))
}

/// Make this folder if it isn't there, and see to it that it is one of this
/// account, which nobody else can write to.
fn own_folder(path: &Path) -> io::Result<()> {
    let mut maker = fs::DirBuilder::new();
    maker.recursive(true).mode(0o700).create(path)?;
    let guard = DirGuard::open(path)?;
    let look = files::look(&guard)?;
    if look.owner() != owner::own_account() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to another account.", path.display()),
        ));
    }
    if look.mode() & 0o077 != 0 {
        // It was made by hand, or copied from somewhere.
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    guard.revalidate()
}

/// The folder with the settings. Nothing is made.
pub(super) fn settings_place() -> io::Result<PathBuf> {
    Ok(base()?.0.join(FOLDER))
}

/// The folder with the settings, which is made if it isn't there.
pub(super) fn settings_folder() -> io::Result<PathBuf> {
    let path = settings_place()?;
    own_folder(&path)?;
    Ok(path)
}

/// The folder with everything else. Nothing is made.
pub(super) fn folder() -> io::Result<PathBuf> {
    Ok(base()?.1.join(FOLDER))
}

/// The folder with everything else, which is made if it isn't there.
pub(super) fn resolve() -> io::Result<PathBuf> {
    let path = folder()?;
    own_folder(&path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_cannot_have_the_name_of_something_else() {
        let root = super::super::tests::Fixture::new();
        let dir = &root.0;
        for name in STATE_DOCUMENTS
            .iter()
            .chain(&[SAMPLE_NAME, "a.txt", ".axn2"])
        {
            assert!(destination(dir, Path::new(name)).is_err(), "{name}");
        }
        for name in ["SETTINGS.axn2", "/etc/report.axn2", "../report.axn2"] {
            assert!(destination(dir, Path::new(name)).is_err(), "{name}");
        }
        let report = dir.join("review.axn2");
        assert_eq!(destination(dir, Path::new("review.axn2")).unwrap(), report);
        assert_eq!(destination(dir, &report).unwrap(), report);
        fs::write(&report, EXAMPLE).unwrap();
        write_settings_in(dir, &Settings::default()).unwrap();
        assert_eq!(report_paths_from(dir).unwrap(), [report]);
    }

    #[test]
    fn only_this_account_can_look_into_its_folders() {
        let (settings, data) = (settings_folder().unwrap(), resolve().unwrap());
        assert_ne!(settings, data);
        for path in [&settings, &data] {
            let mode = || fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(), 0o700);
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            own_folder(path).unwrap();
            assert_eq!(mode(), 0o700);
        }
        assert_eq!(settings_place().unwrap(), settings);
        assert_eq!(folder().unwrap(), data);
    }

    #[test]
    fn something_else_in_the_place_of_the_folder_is_not_replaced() {
        let root = super::super::tests::Fixture::new();
        let path = root.0.join(FOLDER);
        fs::write(&path, b"keep").unwrap();
        assert!(own_folder(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        let link = root.0.join("link");
        std::os::unix::fs::symlink(&root.0, &link).unwrap();
        assert!(own_folder(&link).is_err());
    }
}
