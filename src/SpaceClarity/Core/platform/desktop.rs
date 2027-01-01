//! Hands a folder, a page or a file to the program that the desktop opens it
//! with, and finds the folders that the desktop uses.
use super::{files, power};
use std::{
    env,
    ffi::{CStr, OsStr},
    fs, io,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// A program that is ready to start, apart from its arguments. It doesn't end
/// with SpaceClarity, and gets nothing that was only meant for it.
pub(crate) fn program(name: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(name);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // With these, its window could count as an old one and open behind
        // the others.
        .env_remove("DESKTOP_STARTUP_ID")
        .env_remove("XDG_ACTIVATION_TOKEN")
        .process_group(0);
    if let Some(limit) = power::usual_limit() {
        // SAFETY: the call may be used between a fork and the start of a
        // program, and changes nothing here.
        unsafe {
            command.pre_exec(move || {
                libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
                Ok(())
            });
        }
    }
    command
}

/// Have the desktop open something with the program for its kind.
fn open(target: &OsStr) -> io::Result<()> {
    /// How long it may take to say that there is no such program.
    const ANSWER: Duration = Duration::from_secs(3);
    let mut command = program("xdg-open");
    command.arg(target);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => {
            io::Error::new(error.kind(), "xdg-open was not found. Install xdg-utils.")
        }
        _ => error,
    })?;
    let started = Instant::now();
    while started.elapsed() < ANSWER {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(io::Error::other("No program could open this.")),
            None => thread::sleep(Duration::from_millis(20)),
        }
    }
    // It can start the program itself, and is busy for as long as that runs.
    let waiting = thread::Builder::new()
        .name("program-end".into())
        .spawn(move || child.wait());
    waiting.map(drop)
}

/// The address of a file, for programs that don't take a path.
pub(crate) fn address(path: &Path) -> String {
    format!("file://{}", encoded(path.as_os_str()))
}

/// Every byte that could mean something else is written as `%20`.
pub(crate) fn encoded(text: &OsStr) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte.into());
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Show a folder in the file manager.
pub fn open_folder(path: &Path) -> io::Result<()> {
    let folder = fs::metadata(path)?;
    if !path.is_absolute() || !folder.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    // The desktop's setting for folders can name another program.
    let shown = zbus::blocking::Connection::session().and_then(|session| {
        session.call_method(
            Some("org.freedesktop.FileManager1"),
            "/org/freedesktop/FileManager1",
            Some("org.freedesktop.FileManager1"),
            "ShowFolders",
            &(vec![address(path)], ""),
        )
    });
    match shown {
        Ok(_) => Ok(()),
        Err(_) => open(path.as_os_str()),
    }
}

/// Where a file is that was installed with SpaceClarity. A build of one's own
/// has them in the project's folder.
pub(crate) fn installed(name: &str) -> io::Result<PathBuf> {
    let program = env::current_exe()?;
    let missing = || {
        let text = format!("{name} is missing. Install SpaceClarity again.");
        io::Error::new(io::ErrorKind::NotFound, text)
    };
    let folder = program.parent().ok_or_else(missing)?;
    let beside = folder.join("../share/doc/spaceclarity").join(name);
    let found = [Some(beside), project().map(|folder| folder.join(name))];
    let mut found = found.into_iter().flatten().filter(|path| path.is_file());
    found.next().ok_or_else(missing)?.canonicalize()
}

fn project() -> Option<PathBuf> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    (cfg!(debug_assertions) && folder.is_dir()).then(|| folder.to_owned())
}

pub fn open_licence() -> io::Result<()> {
    open(installed("GPLv3.html")?.as_os_str())
}

pub fn open_help() -> io::Result<()> {
    open(installed("SpaceClarity-Help.html")?.as_os_str())
}

/// Have Steam uninstall a game. It asks first.
pub fn steam_uninstall(app: u32) -> io::Result<()> {
    open(format!("steam://uninstall/{app}").as_ref())
}

/// The folders of this account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Folders {
    pub home: PathBuf,
    /// Where programs keep what they can get again, such as `~/.cache`.
    pub cache: PathBuf,
    /// Where they keep their settings, such as `~/.config`.
    pub config: PathBuf,
    /// Where they keep everything else, such as `~/.local/share`.
    pub data: PathBuf,
    /// Where they keep logs and lists of recent files: `~/.local/state`.
    pub state: PathBuf,
}

impl Folders {
    /// None of the paths goes through a link, apart from folders that aren't
    /// there yet.
    pub(crate) fn find() -> io::Result<Self> {
        Self::find_in(|name| env::var_os(name).map(PathBuf::from))
    }

    fn find_in(variable: impl Fn(&str) -> Option<PathBuf>) -> io::Result<Self> {
        let home = variable("HOME")
            .filter(|home| home.is_absolute())
            .or_else(listed_home)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No home folder"))?
            .canonicalize()?;
        let folder = |name: &str, usual: &str| {
            let set = variable(name).filter(|path| path.is_absolute());
            real(&set.unwrap_or_else(|| home.join(usual)))
        };
        Ok(Self {
            cache: folder("XDG_CACHE_HOME", ".cache"),
            config: folder("XDG_CONFIG_HOME", ".config"),
            data: folder("XDG_DATA_HOME", ".local/share"),
            state: folder("XDG_STATE_HOME", ".local/state"),
            home,
        })
    }

    /// Where people keep files of one kind, such as `DOWNLOAD`. Each language
    /// has other names for these folders, and they can be anywhere. `None` if
    /// there is no such folder, or if it is the home folder itself.
    pub(crate) fn personal(&self, kind: &str) -> Option<PathBuf> {
        let list = fs::read_to_string(self.config.join("user-dirs.dirs"));
        let path = match list
            .as_deref()
            .ok()
            .and_then(|list| chosen(list, kind, &self.home))
        {
            Some(path) => path,
            None => self.home.join(usual_name(kind)?),
        };
        let path = path.canonicalize().ok()?;
        (path.is_dir() && !self.home.starts_with(&path)).then_some(path)
    }
}

/// The home folder from the list of accounts.
fn listed_home() -> Option<PathBuf> {
    // SAFETY: nothing else here asks for an account in this way, and the text
    // is copied right away.
    unsafe {
        let entry = libc::getpwuid(libc::geteuid());
        let home = entry.as_ref()?.pw_dir;
        (!home.is_null()).then(|| OsStr::from_bytes(CStr::from_ptr(home).to_bytes()).into())
    }
}

/// The path without links, as far as it exists.
pub(crate) fn real(path: &Path) -> PathBuf {
    for folder in path.ancestors() {
        if let Ok(found) = folder.canonicalize() {
            let rest = path.strip_prefix(folder).unwrap_or(Path::new(""));
            return if rest.as_os_str().is_empty() {
                found
            } else {
                found.join(rest)
            };
        }
    }
    path.to_owned()
}

fn usual_name(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "DESKTOP" => "Desktop",
        "DOCUMENTS" => "Documents",
        "DOWNLOAD" => "Downloads",
        "MUSIC" => "Music",
        "PICTURES" => "Pictures",
        "VIDEOS" => "Videos",
        _ => return None,
    })
}

/// Find a line such as `XDG_DOWNLOAD_DIR="$HOME/Téléchargements"`.
fn chosen(list: &str, kind: &str, home: &Path) -> Option<PathBuf> {
    let name = format!("XDG_{kind}_DIR=");
    let value = list
        .lines()
        .filter_map(|line| line.trim().strip_prefix(&name))
        .next_back()?;
    let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut plain = String::with_capacity(value.len());
    let mut letters = value.chars();
    while let Some(letter) = letters.next() {
        plain.push(if letter == '\\' {
            letters.next()?
        } else {
            letter
        });
    }
    let path = match plain.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(plain),
    };
    path.is_absolute().then_some(path)
}

/// An amount of money, as it is written where the person lives.
pub fn money(amount: f64) -> String {
    thread_local! {
        static STYLE: Style = Style::of_this_account().unwrap_or_default();
    }
    STYLE.with(|style| style.write(amount))
}

/// How a country writes amounts of money.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Style {
    sign: String,
    point: String,
    gap: String,
    groups: Vec<u8>,
    places: usize,
    before: bool,
    apart: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            sign: "$".into(),
            point: ".".into(),
            gap: ",".into(),
            groups: vec![3],
            places: 2,
            before: true,
            apart: false,
        }
    }
}

impl Style {
    fn of_this_account() -> Option<Self> {
        Self::of(c"")
    }

    /// Ask the C library, which has this for every country.
    fn of(name: &CStr) -> Option<Self> {
        // SAFETY: the texts are copied before this thread goes back to the
        // country that it had, and before the new one is given up.
        unsafe {
            let country = libc::newlocale(
                libc::LC_MONETARY_MASK | libc::LC_CTYPE_MASK,
                name.as_ptr(),
                std::ptr::null_mut(),
            );
            if country.is_null() {
                return None;
            }
            let usual = libc::uselocale(country);
            let style = libc::localeconv()
                .as_ref()
                .and_then(|list| Self::from_list(list));
            libc::uselocale(usual);
            libc::freelocale(country);
            style
        }
    }

    /// # Safety
    /// The texts in the list have to be there, and end with a zero.
    unsafe fn from_list(list: &libc::lconv) -> Option<Self> {
        let text = |text: *const libc::c_char| {
            // SAFETY: as the caller promised.
            let text = unsafe { CStr::from_ptr(text) };
            text.to_str().map(str::to_owned).unwrap_or_default()
        };
        let sign = text(list.currency_symbol);
        // The C language itself has none.
        if sign.is_empty() {
            return None;
        }
        // SAFETY: as the caller promised.
        let groups = unsafe { CStr::from_ptr(list.mon_grouping) }.to_bytes();
        let point = text(list.mon_decimal_point);
        Some(Self {
            sign,
            point: if point.is_empty() { ".".into() } else { point },
            gap: text(list.mon_thousands_sep),
            groups: groups.to_vec(),
            places: usize::try_from(list.frac_digits)
                .ok()
                .filter(|&n| n < 5)
                .unwrap_or(2),
            before: list.p_cs_precedes == 1,
            apart: list.p_sep_by_space == 1,
        })
    }

    fn write(&self, amount: f64) -> String {
        let text = format!("{:.*}", self.places, amount.abs());
        let (whole, rest) = text.split_once('.').unwrap_or((&text, ""));
        let mut number = self.grouped(whole);
        if !rest.is_empty() {
            number.push_str(&self.point);
            number.push_str(rest);
        }
        // The amount and its sign never end up on two lines.
        let space = if self.apart { "\u{a0}" } else { "" };
        let sign = &self.sign;
        let minus = if amount < 0.0 { "-" } else { "" };
        if self.before {
            format!("{minus}{sign}{space}{number}")
        } else {
            format!("{minus}{number}{space}{sign}")
        }
    }

    fn grouped(&self, whole: &str) -> String {
        let mut parts = Vec::new();
        let mut rest = whole;
        let mut groups = self.groups.iter().copied();
        let mut size = groups.next().unwrap_or(0);
        // The last size counts for all that are left. 127 ends the groups.
        while (1..127).contains(&size) && rest.len() > usize::from(size) {
            let (left, part) = rest.split_at(rest.len() - usize::from(size));
            parts.push(part);
            rest = left;
            size = groups.next().unwrap_or(size);
        }
        parts.push(rest);
        parts.reverse();
        parts.join(&self.gap)
    }
}

/// Whether a program of this name is installed.
pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    let usual = ["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];
    let places = env::var_os("PATH").unwrap_or_default();
    let places = env::split_paths(&places).chain(usual.map(PathBuf::from));
    places
        .filter(|place| place.is_absolute())
        .map(|place| place.join(name))
        .find(|path| files::runs(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_no_sign_that_means_something_else() {
        let path = Path::new("/home/ann/Été 100%#1.txt");
        assert_eq!(
            address(path),
            "file:///home/ann/%C3%89t%C3%A9%20100%25%231.txt"
        );
    }

    #[test]
    fn personal_folders_follow_the_desktops_list() {
        let list = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n\
                    XDG_MUSIC_DIR=\"/mnt/data/My \\\"Music\\\"\"\nXDG_VIDEOS_DIR=\"$HOME/\"\n";
        let home = Path::new("/home/ann");
        let find = |kind| chosen(list, kind, home);
        assert_eq!(find("DOWNLOAD"), Some(home.join("Téléchargements")));
        assert_eq!(find("MUSIC"), Some("/mnt/data/My \"Music\"".into()));
        assert_eq!(find("VIDEOS"), Some(home.join("")));
        assert_eq!(find("DESKTOP"), None);
    }

    #[test]
    fn folders_of_the_account_come_without_links() {
        let scratch =
            crate::Core::tests_folder().join(format!("sc-folders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(scratch.join("real/ann/.config")).unwrap();
        fs::create_dir_all(scratch.join("real/ann/Musique")).unwrap();
        std::os::unix::fs::symlink(scratch.join("real"), scratch.join("home")).unwrap();
        let home = scratch.join("home/ann");
        let folders = Folders::find_in(|name| match name {
            "HOME" => Some(home.clone()),
            // Not a full path, so it doesn't count.
            "XDG_CACHE_HOME" => Some("cache".into()),
            "XDG_STATE_HOME" => Some(home.join("somewhere/else")),
            _ => None,
        })
        .unwrap();
        let real = scratch.canonicalize().unwrap().join("real/ann");
        assert_eq!(folders.home, real);
        assert_eq!(folders.cache, real.join(".cache"));
        assert_eq!(folders.data, real.join(".local/share"));
        assert_eq!(folders.state, real.join("somewhere/else"));
        let list = "XDG_MUSIC_DIR=\"$HOME/Musique\"\nXDG_DOCUMENTS_DIR=\"$HOME/\"\n";
        fs::write(real.join(".config/user-dirs.dirs"), list).unwrap();
        assert_eq!(folders.personal("MUSIC"), Some(real.join("Musique")));
        assert_eq!(folders.personal("DOCUMENTS"), None);
        assert_eq!(folders.personal("PICTURES"), None);
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn money_follows_the_country() {
        let usual = Style::default();
        assert_eq!(usual.write(1234567.891), "$1,234,567.89");
        assert_eq!(usual.write(0.5), "$0.50");
        let german = Style {
            sign: "€".into(),
            point: ",".into(),
            gap: ".".into(),
            before: false,
            apart: true,
            ..usual.clone()
        };
        assert_eq!(german.write(1234.5), "1.234,50\u{a0}€");
        assert_eq!(german.write(-3.0), "-3,00\u{a0}€");
        let indian = Style {
            sign: "₹".into(),
            groups: vec![3, 2],
            ..usual.clone()
        };
        assert_eq!(indian.write(12345678.0), "₹1,23,45,678.00");
        let japanese = Style {
            sign: "￥".into(),
            places: 0,
            ..usual
        };
        assert_eq!(japanese.write(1500.0), "￥1,500");
        assert_eq!(Style::of(c"C"), None);
    }
}
