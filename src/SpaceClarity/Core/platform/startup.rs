//! SpaceClarity's own entry among the programs that open when the account signs
//! in. Only the switch in Settings makes one. Copied settings never do, and a
//! file of this name that isn't SpaceClarity's own stays as it is.
use crate::Core::{APP_ID, localise::t, platform::desktop::Folders, system::KeyFile};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const GROUP: &str = "Desktop Entry";

fn changed() -> io::Error {
    io::Error::other(t(
        "Startup changed elsewhere. Review the setting and try again.",
    ))
}

/// The command in the entry. Its rules ask for quotes, for a backslash before
/// some characters in them, and for another one before each backslash.
fn command(exe: &str) -> io::Result<String> {
    if !exe.starts_with('/') || exe.contains(['\0', '\n', '\r']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut quoted = String::with_capacity(exe.len() + 2);
    for letter in exe.chars() {
        match letter {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(letter);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(letter),
        }
    }
    Ok(format!("\"{quoted}\" --background"))
}

fn contents(exe: &str) -> io::Result<String> {
    Ok(format!(
        "[{GROUP}]\nType=Application\nName=SpaceClarity\nExec={}\nIcon={APP_ID}\nTerminal=false\n",
        command(exe)?
    ))
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum Entry {
    Vacant,
    Current,
    /// It opens SpaceClarity where it was before, and it isn't there any more.
    Moved,
    Foreign,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct Snapshot {
    exe: String,
    /// What the file has in it, to put it back if something goes wrong.
    text: Option<String>,
    entry: Entry,
    /// The desktop can turn an entry off and leave it where it is.
    allowed: bool,
}

impl Snapshot {
    fn new(exe: String, previous: &str, text: Option<String>) -> io::Result<Self> {
        let here = command(&exe)?;
        let file = text.as_deref().map(KeyFile::parse).unwrap_or_default();
        let entry = match (&text, file.get(GROUP, "Exec")) {
            (None, _) => Entry::Vacant,
            (_, Some(command)) if command == here => Entry::Current,
            (_, Some(other))
                if command(previous).is_ok_and(|old| old == other)
                    && matches!(fs::exists(previous), Ok(false)) =>
            {
                Entry::Moved
            }
            _ => Entry::Foreign,
        };
        let allowed =
            !file.is(GROUP, "Hidden", true) && !file.is(GROUP, "X-GNOME-Autostart-enabled", false);
        Ok(Self {
            exe,
            text,
            entry,
            allowed,
        })
    }

    pub(crate) fn current(&self) -> bool {
        self.entry == Entry::Current
    }

    pub(crate) fn active(&self) -> bool {
        self.current() && self.allowed
    }

    pub(crate) fn can_toggle(&self) -> bool {
        self.entry != Entry::Foreign
    }

    pub(crate) fn removable(&self) -> bool {
        self.entry == Entry::Moved
    }

    pub(crate) fn note(&self) -> String {
        match self.entry {
            Entry::Foreign => {
                t("Another startup entry uses this name. It has been left unchanged.")
            }
            Entry::Moved => {
                t("The startup entry points to an earlier location. Turn startup on to update it.")
            }
            _ => t("Open SpaceClarity in the tray when I sign in."),
        }
    }
}

fn place(config: &Path) -> PathBuf {
    config.join("autostart").join(format!("{APP_ID}.desktop"))
}

fn read_at(path: &Path, exe: &str, previous: &str) -> io::Result<Snapshot> {
    let text = match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Snapshot::new(exe.to_owned(), previous, text)
}

fn put(path: &Path, text: Option<&str>) -> io::Result<()> {
    match text {
        Some(text) => KeyFile::parse(text).write(path),
        None => match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

/// Make or remove the entry, as long as it is still the one that was shown, and
/// then save the settings. If that fails, it is put back.
fn update_at(
    path: &Path,
    shown: &Snapshot,
    previous: &str,
    enable: bool,
    save: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    if !shown.can_toggle() || read_at(path, &shown.exe, previous)? != *shown {
        return Err(changed());
    }
    let new = enable.then(|| contents(&shown.exe)).transpose()?;
    put(path, new.as_deref())?;
    let verified = read_at(path, &shown.exe, previous).and_then(|now| {
        if now.active() == enable {
            Ok(())
        } else {
            Err(changed())
        }
    });
    let saved = verified.and_then(|()| save(if enable { &shown.exe } else { "" }));
    saved.map_err(|error| match put(path, shown.text.as_deref()) {
        Ok(()) => error,
        Err(rollback) => io::Error::other(format!(
            "{error} {} {rollback}",
            t("Could not restore the previous startup entry.")
        )),
    })
}

/// This program, where it is now.
fn here() -> io::Result<String> {
    // An AppImage is mounted in another folder each time.
    let path = match std::env::var_os("APPIMAGE").map(PathBuf::from) {
        Some(image) if image.is_absolute() && image.is_file() => image,
        _ => std::env::current_exe()?,
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| io::ErrorKind::InvalidInput.into())
}

pub(crate) fn read(previous: &str) -> io::Result<Snapshot> {
    read_at(&place(&Folders::find()?.config), &here()?, previous)
}

pub(crate) fn update(
    shown: &Snapshot,
    previous: &str,
    enable: bool,
    save: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    let path = place(&Folders::find()?.config);
    update_at(&path, shown, previous, enable, save)
}

/// Take out the entry that opens this program, once it is uninstalled.
#[allow(dead_code, reason = "the uninstaller uses it")]
pub(crate) fn forget(exe: &str) -> io::Result<()> {
    forget_at(&place(&Folders::find()?.config), exe)
}

#[allow(dead_code, reason = "the uninstaller uses it")]
fn forget_at(path: &Path, exe: &str) -> io::Result<()> {
    if read_at(path, exe, "")?.current() {
        put(path, None)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "/home/me/App Folder/📂/spaceclarity";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Self {
            let folder = crate::Core::tests_folder()
                .join(format!("sc-startup-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn file(&self) -> PathBuf {
            place(&self.0)
        }

        fn read(&self, previous: &str) -> Snapshot {
            read_at(&self.file(), HERE, previous).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_command_follows_the_rules_for_desktop_entries() {
        assert_eq!(command(HERE).unwrap(), format!("\"{HERE}\" --background"));
        assert_eq!(
            command(r#"/a b/50% "x"/$y\z"#).unwrap(),
            r#""/a b/50%% \\"x\\"/\\$y\\\\z" --background"#
        );
        for wrong in ["", "spaceclarity", "/a\0b", "/a\nHidden=false"] {
            assert!(command(wrong).is_err(), "{wrong:?}");
        }
        let text = contents(HERE).unwrap();
        let file = KeyFile::parse(&text);
        assert_eq!(file.get(GROUP, "Name"), Some("SpaceClarity"));
        assert_eq!(
            file.get(GROUP, "Exec"),
            Some(command(HERE).unwrap().as_str())
        );
    }

    #[test]
    fn only_the_entry_of_an_uninstalled_program_is_taken_out() {
        let fixture = Fixture::new("forget");
        fs::create_dir_all(fixture.file().parent().unwrap()).unwrap();
        for (exe, stays) in [("/opt/other/spaceclarity", true), (HERE, false)] {
            fs::write(fixture.file(), contents(exe).unwrap()).unwrap();
            forget_at(&fixture.file(), HERE).unwrap();
            assert_eq!(fixture.file().exists(), stays, "{exe}");
        }
        forget_at(&fixture.file(), HERE).unwrap();
    }

    #[test]
    fn it_is_turned_on_and_off() {
        let fixture = Fixture::new("on");
        let shown = fixture.read("");
        assert!(!shown.active() && shown.can_toggle() && !shown.removable());
        let mut saved = String::new();
        let keep = |path: &str| {
            saved = path.to_owned();
            Ok(())
        };
        update_at(&fixture.file(), &shown, "", true, keep).unwrap();
        assert_eq!(saved, HERE);
        let shown = fixture.read(HERE);
        assert!(shown.active() && shown.can_toggle());
        // The desktop turned it off. That is another entry than the one shown.
        let mut file = KeyFile::read(&fixture.file()).unwrap();
        file.set(GROUP, "Hidden", Some("true"));
        file.write(&fixture.file()).unwrap();
        let refused = update_at(&fixture.file(), &shown, HERE, false, |_| panic!());
        assert!(refused.is_err());
        let shown = fixture.read(HERE);
        assert!(shown.current() && !shown.active() && shown.can_toggle());
        update_at(&fixture.file(), &shown, HERE, true, |_| Ok(())).unwrap();
        let shown = fixture.read(HERE);
        assert!(shown.active());
        update_at(&fixture.file(), &shown, HERE, false, |path| {
            assert_eq!(path, "");
            Ok(())
        })
        .unwrap();
        assert!(!fixture.file().exists());
        assert_eq!(fixture.read("").entry, Entry::Vacant);
    }

    #[test]
    fn an_entry_of_something_else_stays() {
        let fixture = Fixture::new("foreign");
        let folder = fixture.file().parent().unwrap().to_owned();
        fs::create_dir_all(&folder).unwrap();
        let old = fixture.0.join("old/spaceclarity");
        let old_path = old.to_str().unwrap();
        let extra = format!("[{GROUP}]\nExec={} --demo\n", command(old_path).unwrap());
        for text in ["[Desktop Entry]\nExec=something\n", "nonsense", "", &extra] {
            fs::write(fixture.file(), text).unwrap();
            let shown = fixture.read(old_path);
            assert!(!shown.active() && !shown.can_toggle() && !shown.removable());
            for enable in [false, true] {
                let refused = update_at(&fixture.file(), &shown, old_path, enable, |_| panic!());
                assert!(refused.is_err());
            }
            assert_eq!(fs::read_to_string(fixture.file()).unwrap(), text);
        }
        // SpaceClarity's own entry from where it was before can be replaced, but
        // not as long as that one is still there.
        fs::write(fixture.file(), contents(old_path).unwrap()).unwrap();
        assert!(fixture.read(old_path).removable());
        assert!(!fixture.read("").can_toggle());
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "").unwrap();
        assert!(!fixture.read(old_path).can_toggle());
        fs::remove_file(&old).unwrap();
        let shown = fixture.read(old_path);
        update_at(&fixture.file(), &shown, old_path, true, |_| Ok(())).unwrap();
        assert!(fixture.read(HERE).active());
    }

    #[test]
    fn a_failure_puts_everything_back() {
        let fixture = Fixture::new("back");
        let fail = |_: &str| Err(io::ErrorKind::PermissionDenied.into());
        let shown = fixture.read("");
        assert!(update_at(&fixture.file(), &shown, "", true, fail).is_err());
        assert!(!fixture.file().exists());
        update_at(&fixture.file(), &shown, "", true, |_| Ok(())).unwrap();
        let text = fs::read_to_string(fixture.file()).unwrap();
        let shown = fixture.read(HERE);
        assert!(update_at(&fixture.file(), &shown, HERE, false, fail).is_err());
        assert_eq!(fs::read_to_string(fixture.file()).unwrap(), text);
    }
}
