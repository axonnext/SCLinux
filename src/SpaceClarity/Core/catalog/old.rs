//! What a package manager doesn't need any more: earlier kernels, runtimes
//! that no Flatpak app uses, and earlier versions of Snap apps. SpaceClarity
//! only finds them. The package manager itself removes them.
use super::*;
use crate::Core::{activity::installer::Kind, apps::Kept, platform::desktop};
use std::{
    cmp::Ordering as Order,
    io::Read,
    process::{Command, Stdio},
    time::Instant,
};

/// A program of the system, and never one from the account's own folders.
fn system_program(name: &str) -> io::Result<PathBuf> {
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .map(|place| Path::new(place).join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// What a program of the system says, in English.
pub(crate) fn answer(name: &str, args: &[&str]) -> io::Result<String> {
    let mut command = Command::new(system_program(name)?);
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("LC_ALL", "C.UTF-8");
    finish(command, Duration::from_secs(20))
}

/// Wait for a program to end, and take down what it says.
pub(crate) fn finish(mut command: Command, limit: Duration) -> io::Result<String> {
    const MOST: u64 = 16 << 20;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let read = output.map(|output| output.take(MOST).read_to_end(&mut text));
        read.transpose().map(|_| text)
    });
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    let text = reader.join().map_err(|_| io::ErrorKind::Other)??;
    if status.success() {
        Ok(String::from_utf8_lossy(&text).into_owned())
    } else {
        Err(io::Error::other(format!("It ended with {status}.")))
    }
}

/// Compare two versions as people do: 6.8.0-101 is newer than 6.8.0-45.
fn compare(a: &str, b: &str) -> Order {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    let number = |text: &[u8]| text.iter().take_while(|b| b.is_ascii_digit()).count();
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Order::Equal,
            (None, _) => return Order::Less,
            (_, None) => return Order::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (one, two) = (&a[..number(a)], &b[..number(b)]);
                (a, b) = (&a[one.len()..], &b[two.len()..]);
                let plain = |digits: &[u8]| {
                    let zeros = digits.iter().take_while(|b| **b == b'0').count();
                    digits[zeros..].to_vec()
                };
                let (one, two) = (plain(one), plain(two));
                let order = one.len().cmp(&two.len()).then_with(|| one.cmp(&two));
                if order != Order::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) if x == y => (a, b) = (&a[1..], &b[1..]),
            (Some(x), Some(y)) => return x.cmp(y),
        }
    }
}

/// A kernel that is installed, with the packages that only it has.
#[derive(Clone, Debug, PartialEq)]
struct Kernel {
    /// What `uname -r` says while it runs.
    release: String,
    packages: Vec<String>,
}

/// The kernels among the packages of Debian and its relatives.
fn debian_kernels(installed: &[String]) -> Vec<Kernel> {
    let image = |name: &String| {
        let rest = name.strip_prefix("linux-image-")?;
        let release = rest.strip_prefix("unsigned-").unwrap_or(rest);
        // `linux-image-generic` only stands for the newest one.
        let numbered = release.starts_with(|c: char| c.is_ascii_digit());
        (numbered && !release.ends_with("-dbg")).then(|| release.to_owned())
    };
    let mut releases: Vec<_> = installed.iter().filter_map(image).collect();
    releases.sort();
    releases.dedup();
    // `linux-headers-6.8.0-45` is for every flavour of this version.
    let base = |release: &str| {
        let end = release.rsplit_once('-');
        end.map_or(String::new(), |(base, _)| base.to_owned())
    };
    let bases: Vec<_> = releases.iter().map(|release| base(release)).collect();
    let kernels = releases.iter().zip(&bases).map(|(release, common)| {
        let alone = bases.iter().filter(|other| *other == common).count() == 1;
        let own = installed.iter().filter(|name| {
            let Some(rest) = name.strip_prefix("linux-") else {
                return false;
            };
            let of = |version: &str| {
                let kind = rest.strip_suffix(version).and_then(|s| s.strip_suffix('-'));
                kind.is_some_and(|kind| {
                    matches!(
                        kind,
                        "image"
                            | "image-unsigned"
                            | "modules"
                            | "modules-extra"
                            | "headers"
                            | "tools"
                            | "buildinfo"
                    )
                })
            };
            of(release) || (alone && !common.is_empty() && of(common))
        });
        Kernel {
            release: release.clone(),
            packages: own.cloned().collect(),
        }
    });
    kernels.collect()
}

/// The same for Fedora and its relatives, from lines with a name and a version.
fn fedora_kernels(lines: &str) -> Vec<Kernel> {
    const PARTS: [&str; 9] = [
        "kernel",
        "kernel-core",
        "kernel-devel",
        "kernel-devel-matched",
        "kernel-modules",
        "kernel-modules-core",
        "kernel-modules-extra",
        "kernel-modules-internal",
        "kernel-uki-virt",
    ];
    let all: Vec<_> = lines
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(name, _)| PARTS.contains(name))
        .collect();
    let mut kernels: Vec<Kernel> = Vec::new();
    for (_, release) in all.iter().filter(|(name, _)| *name == "kernel-core") {
        let own = all.iter().filter(|(_, version)| version == release);
        kernels.push(Kernel {
            release: (*release).to_owned(),
            packages: own
                .map(|(name, version)| format!("{name}-{version}"))
                .collect(),
        });
    }
    kernels
}

/// The kernels that aren't needed any more. The one that runs stays, and the
/// newest. If that is the same one, an earlier one stays as well, in case the
/// newest doesn't start the next time.
fn unneeded(mut kernels: Vec<Kernel>, running: &str) -> Vec<Kernel> {
    kernels.sort_by(|a, b| compare(&b.release, &a.release));
    if !kernels.iter().any(|kernel| kernel.release == running) {
        // It is from somewhere else, so nothing here is certain.
        return Vec::new();
    }
    let newest_runs = kernels
        .first()
        .is_some_and(|kernel| kernel.release == running);
    let keep = if newest_runs { 2 } else { 1 };
    let old = kernels.into_iter().skip(keep);
    old.filter(|kernel| kernel.release != running && !kernel.packages.is_empty())
        .collect()
}

fn kernels() -> Vec<Kernel> {
    // These systems come as a whole, and keep earlier versions by themselves.
    if Path::new("/run/ostree-booted").exists() {
        return Vec::new();
    }
    let Ok(running) = fs::read_to_string("/proc/sys/kernel/osrelease") else {
        return Vec::new();
    };
    let all = if Path::new("/var/lib/dpkg/status").exists() {
        let format = "-f=${db:Status-Abbrev}\\t${Package}\\n";
        let list = answer("dpkg-query", &["-W", format, "linux-*"]).unwrap_or_default();
        let names: Vec<_> = list
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(state, _)| state.trim_end().ends_with('i'))
            .map(|(_, name)| name.to_owned())
            .collect();
        debian_kernels(&names)
    } else {
        let format = "%{NAME}\\t%{VERSION}-%{RELEASE}.%{ARCH}\\n";
        fedora_kernels(&answer("rpm", &["-qa", "--qf", format, "kernel*"]).unwrap_or_default())
    };
    unneeded(all, running.trim())
}

/// What Flatpak calls its apps and runtimes for everybody, and for one account.
pub(super) const SYSTEM: &str = "--system";
pub(super) const USER: &str = "--user";

/// A runtime that no Flatpak app uses: its name, kind and version as Flatpak
/// writes them.
#[derive(Debug, PartialEq)]
struct Runtime {
    name: String,
    arch: String,
    branch: String,
}

/// Read the table that Flatpak shows before it asks whether to go on. Nobody
/// answers it, so it stops there.
fn unused_runtimes(table: &str, arch: &str) -> Vec<Runtime> {
    let rows = table.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let number = words.next()?.strip_suffix('.')?;
        number.parse::<u32>().ok()?;
        // A box for how far it is comes before the name in some versions.
        let name = words.find(|word| !word.starts_with('[') && *word != "]")?;
        let branch = words.next()?;
        let plain = |text: &str| {
            text.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
        };
        (name.contains('.') && plain(name) && plain(branch)).then(|| Runtime {
            name: name.to_owned(),
            arch: arch.to_owned(),
            branch: branch.to_owned(),
        })
    });
    rows.collect()
}

fn runtimes(place: &str) -> Vec<Runtime> {
    let Some(flatpak) = desktop::find_program("flatpak") else {
        return Vec::new();
    };
    let ask = |args: &[&str]| {
        let mut command = Command::new(&flatpak);
        command.args(args).env("LC_ALL", "C.UTF-8");
        // It ends with an error, because nobody said yes.
        said(command, Duration::from_secs(20))
    };
    let arch = ask(&["--default-arch"]);
    let arch = arch.trim();
    if arch.is_empty() {
        return Vec::new();
    }
    unused_runtimes(&ask(&["uninstall", "--unused", place]), arch)
}

/// What a program says, whether it was content or not.
pub(crate) fn said(mut command: Command, limit: Duration) -> String {
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let output = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = output.map(|output| output.take(1 << 20).read_to_end(&mut text));
        text
    });
    let start = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if start.elapsed() >= limit {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.wait();
    String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
}

/// The earlier versions that Snap keeps: the name of the app and the number.
fn old_snaps(list: &str) -> Vec<(String, String)> {
    let rows = list.lines().skip(1).filter_map(|line| {
        let words: Vec<_> = line.split_whitespace().collect();
        let (&name, &revision, notes) = (words.first()?, words.get(2)?, words.last()?);
        let old = notes.split(',').any(|note| note == "disabled");
        let plain = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            && revision
                .trim_start_matches('x')
                .bytes()
                .all(|b| b.is_ascii_digit());
        (old && plain).then(|| (name.to_owned(), revision.to_owned()))
    });
    rows.collect()
}

fn snaps() -> Vec<(String, String)> {
    old_snaps(&answer("snap", &["list", "--all"]).unwrap_or_default())
}

impl Catalogue<'_> {
    pub(super) fn old_system_files(&mut self) {
        for kernel in kernels() {
            let modules = ["/usr/lib/modules", "/lib/modules"]
                .map(|place| Path::new(place).join(&kernel.release))
                .into_iter()
                .find(|folder| trusted(folder));
            let Some(modules) = modules else { continue };
            self.package(
                &format!("Linux {}", kernel.release),
                "An earlier kernel. The one that runs now stays, and so does the newest other one.",
                modules,
                Action::Packages,
                kernel.packages,
            );
        }
        for (name, revision) in snaps() {
            let file = format!("/var/lib/snapd/snaps/{name}_{revision}.snap");
            self.package(
                &format!("{name} ({revision})"),
                "An earlier version of a Snap app. You can’t go back to it afterwards.",
                file.into(),
                Action::Snap,
                vec![name, revision],
            );
        }
    }

    /// The runtimes of everybody or of this account, by what Flatpak calls it.
    pub(super) fn old_runtimes(&mut self, place: &str) {
        let top = if place == USER {
            self.loc.usual().data.join("flatpak")
        } else {
            "/var/lib/flatpak".into()
        };
        for Runtime { name, arch, branch } in runtimes(place) {
            let folder = top.join("runtime").join(&name).join(&arch).join(&branch);
            self.package(
                &format!("{name} {branch}"),
                "No Flatpak app uses this runtime. It is downloaded again if an app needs it.",
                folder,
                Action::Flatpak,
                vec![place.into(), format!("runtime/{name}/{arch}/{branch}")],
            );
        }
    }

    fn package(
        &mut self,
        label: &str,
        detail: &str,
        path: PathBuf,
        action: Action,
        packages: Vec<String>,
    ) {
        if let Some(rule) = self.add(OLD, label, detail, path, action, false, 0, 0) {
            rule.reach.packages = packages;
        }
    }
}

/// Have the package manager remove what this entry is for.
pub(crate) fn remove(rule: &Rule) -> io::Result<()> {
    let names: Vec<&str> = rule.reach.packages.iter().map(String::as_str).collect();
    let refused = || io::Error::from(io::ErrorKind::InvalidInput);
    if rule.group != OLD || names.is_empty() {
        return Err(refused());
    }
    match (rule.action, names.as_slice()) {
        (Action::Packages, names) => remove_packages(names),
        (Action::Flatpak, [place @ (USER | SYSTEM), name]) => {
            let flatpak = desktop::find_program("flatpak").ok_or_else(refused)?;
            let mut command = Command::new(flatpak);
            command.args(["uninstall", "--noninteractive", "-y", place, name]);
            finish(command, LONG).map(drop)
        }
        (Action::Snap, [name, revision]) => {
            let mut command = Command::new(system_program("snap")?);
            command
                .args(["remove", name, "--revision", revision])
                .env_clear()
                .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin");
            finish(command, LONG).map(drop)
        }
        _ => Err(refused()),
    }
}

/// A kernel takes a while, because the menu for the next start is made again.
pub(crate) const LONG: Duration = Duration::from_secs(900);

/// What `apt-get` would remove, from what it says when it only pretends.
fn would_go(plan: &str) -> Vec<&str> {
    plan.lines()
        .filter_map(|line| {
            line.strip_prefix("Remv ")
                .or_else(|| line.strip_prefix("Purg "))
        })
        .filter_map(|rest| rest.split_whitespace().next())
        .collect()
}

fn remove_packages(names: &[&str]) -> io::Result<()> {
    if Path::new("/var/lib/dpkg/status").exists() {
        let plan = answer("apt-get", &[&["-s", "purge"], names].concat())?;
        let others = would_go(&plan)
            .into_iter()
            .any(|name| !names.contains(&name));
        if others || would_go(&plan).is_empty() {
            return Err(io::Error::other("Other packages need it."));
        }
        let mut command = Command::new(system_program("apt-get")?);
        command
            .args(["-y", "-q", "-o", "DPkg::Lock::Timeout=60", "purge"])
            .args(names);
        manage(command)
    } else {
        let mut command = Command::new(system_program("dnf")?);
        command.args(DNF_REMOVE).args(names);
        manage(command)
    }
}

/// Without the setting, `dnf` also takes off every package that came along with
/// one of these and that nothing needs any more. Nobody was shown those.
const DNF_REMOVE: &[&str] = &[
    "-y",
    "-q",
    "--setopt=clean_requirements_on_remove=False",
    "remove",
];

/// Take off an app and nothing else. Nothing that other packages need goes.
pub(crate) fn remove_app(name: &str) -> Result<(), Kept> {
    if Path::new("/var/lib/dpkg/status").exists() {
        let plan = answer("apt-get", &["-s", "remove", "--", name])?;
        let all = would_go(&plan);
        if all.iter().any(|other| *other != name) {
            return Err(Kept::Needed);
        }
        let mut command = Command::new(system_program("apt-get")?);
        command.args([
            "-y",
            "-q",
            "-o",
            "DPkg::Lock::Timeout=60",
            "remove",
            "--",
            name,
        ]);
        manage(command)?;
    } else if Path::new("/var/lib/pacman/local").is_dir() {
        answer("pacman", &["-Rp", "--", name]).map_err(|_| Kept::Needed)?;
        let mut command = Command::new(system_program("pacman")?);
        command.args(["-R", "--noconfirm", "--", name]);
        manage(command)?;
    } else {
        answer("rpm", &["-e", "--test", "--", name]).map_err(|_| Kept::Needed)?;
        let (program, args): (_, &[&str]) = ["dnf5", "dnf", "zypper"]
            .iter()
            .find_map(|program| {
                let args: &[&str] = match *program {
                    "zypper" => &["--non-interactive", "remove"],
                    _ => DNF_REMOVE,
                };
                Some((system_program(program).ok()?, args))
            })
            .ok_or(Kept::Failed)?;
        let mut command = Command::new(program);
        command.args(args).arg(name);
        manage(command)?;
    }
    Ok(())
}

pub(crate) fn remove_snap(name: &str) -> Result<(), Kept> {
    let mut command = Command::new(system_program("snap")?);
    command.args(["remove", name]);
    manage(command)?;
    Ok(())
}

pub(crate) fn remove_flatpak(id: &str) -> Result<(), Kept> {
    let mut command = Command::new(system_program("flatpak")?);
    command.args(["uninstall", "--system", "--noninteractive", "-y", "--app"]);
    command.args(["--", id]);
    manage(command)?;
    Ok(())
}

/// Install the package in a file, with the other ones that it needs. Nothing is
/// removed for it. Returns what the package manager ended with.
pub(crate) fn install(path: &Path) -> io::Result<u32> {
    let refused = || io::Error::from(io::ErrorKind::InvalidInput);
    if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
        return Err(refused());
    }
    let managers = match Kind::of(path)? {
        Kind::Program | Kind::Script => return Err(refused()),
        package => package.managers().iter(),
    };
    let found = managers.filter_map(|name| Some((*name, system_program(name).ok()?)));
    let (name, program) = { found }.next().ok_or_else(refused)?;
    let args: &[&str] = match name {
        "apt-get" => &[
            "-y",
            "-q",
            "--no-remove",
            "-o",
            "DPkg::Lock::Timeout=60",
            "install",
        ],
        "zypper" => &["--non-interactive", "install", "--allow-unsigned-rpm"],
        "pacman" => &["-U", "--noconfirm"],
        "flatpak" => &["install", "--system", "--noninteractive", "-y"],
        _ => &["-y", "-q", "install"],
    };
    let mut command = Command::new(program);
    command.args(args).arg(path).stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let status = for_packages(&mut command).status()?;
    let code = status.code().and_then(|code| u32::try_from(code).ok());
    code.ok_or_else(|| io::ErrorKind::Interrupted.into())
}

/// A package manager doesn't need anything of the account that asks.
fn for_packages(command: &mut Command) -> &mut Command {
    command
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("HOME", "/root")
        .env("LC_ALL", "C.UTF-8")
}

fn manage(mut command: Command) -> io::Result<()> {
    for_packages(&mut command);
    finish(command, LONG).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        for (old, new) in [
            ("6.8.0-45-generic", "6.8.0-101-generic"),
            ("6.9.12", "6.10.1"),
            ("6.11.4-201.fc40.x86_64", "6.11.4-301.fc41.x86_64"),
            ("6.1.0-9-amd64", "6.1.0-25-amd64"),
            ("6.1", "6.1.1"),
        ] {
            assert_eq!(compare(old, new), Order::Less, "{old} {new}");
            assert_eq!(compare(new, old), Order::Greater);
            assert_eq!(compare(new, new), Order::Equal);
        }
        assert_eq!(compare("6.08", "6.8"), Order::Equal);
    }

    #[test]
    fn kernels_of_debian_have_their_own_packages() {
        let all = names(&[
            "linux-image-generic",
            "linux-headers-generic",
            "linux-image-6.8.0-45-generic",
            "linux-modules-6.8.0-45-generic",
            "linux-modules-extra-6.8.0-45-generic",
            "linux-headers-6.8.0-45-generic",
            "linux-headers-6.8.0-45",
            "linux-image-unsigned-6.8.0-50-generic",
            "linux-modules-6.8.0-50-generic",
            "linux-image-6.8.0-50-lowlatency",
            "linux-headers-6.8.0-50",
            "linux-firmware",
            "linux-libc-dev",
        ]);
        let kernels = debian_kernels(&all);
        let releases: Vec<_> = kernels.iter().map(|k| k.release.as_str()).collect();
        assert_eq!(
            releases,
            [
                "6.8.0-45-generic",
                "6.8.0-50-generic",
                "6.8.0-50-lowlatency"
            ]
        );
        assert_eq!(kernels[0].packages, all[2..7]);
        // Two kernels use the same headers, so they stay with the other one.
        assert_eq!(kernels[1].packages, all[7..9]);
        assert_eq!(kernels[2].packages, all[9..10]);
    }

    #[test]
    fn kernels_of_fedora_have_their_own_packages() {
        let list = "kernel\t6.11.4-301.fc41.x86_64\nkernel-core\t6.11.4-301.fc41.x86_64\n\
                    kernel-modules\t6.11.4-301.fc41.x86_64\nkernel-headers\t6.11.3-300.fc41.x86_64\n\
                    kernel-core\t6.10.1-200.fc40.x86_64\nkernel-tools\t6.10.1-200.fc40.x86_64\n";
        let kernels = fedora_kernels(list);
        assert_eq!(kernels.len(), 2);
        assert_eq!(
            kernels[0].packages,
            [
                "kernel-6.11.4-301.fc41.x86_64",
                "kernel-core-6.11.4-301.fc41.x86_64",
                "kernel-modules-6.11.4-301.fc41.x86_64"
            ]
        );
        assert_eq!(kernels[1].packages, ["kernel-core-6.10.1-200.fc40.x86_64"]);
    }

    #[test]
    fn the_running_kernel_and_another_one_always_stay() {
        let all = |releases: &[&str]| -> Vec<Kernel> {
            let kernel = |release: &&str| Kernel {
                release: (*release).to_owned(),
                packages: names(&[release]),
            };
            releases.iter().map(kernel).collect()
        };
        let old = |releases: &[&str], running| -> Vec<String> {
            let old = unneeded(all(releases), running);
            old.into_iter().map(|kernel| kernel.release).collect()
        };
        let four = ["6.8-9", "6.8-50", "6.8-45", "6.8-101"];
        assert_eq!(old(&four, "6.8-101"), ["6.8-45", "6.8-9"]);
        assert_eq!(old(&four, "6.8-50"), ["6.8-45", "6.8-9"]);
        assert_eq!(old(&four, "6.8-9"), ["6.8-50", "6.8-45"]);
        assert!(old(&["6.8-9", "6.8-50"], "6.8-9").is_empty());
        assert!(old(&["6.8-9", "6.8-50"], "6.8-50").is_empty());
        assert!(old(&["6.8-9"], "6.8-9").is_empty());
        // A kernel that no package has could be anything.
        assert!(old(&four, "6.12-custom").is_empty());
    }

    #[test]
    fn runtimes_and_snaps_are_read_from_the_tables() {
        let table = "\n        ID                         Branch       Op\n \
                     1.     org.gnome.Platform         45           r\n \
                     2. [-] org.kde.Platform.Locale    5.15-22.08   r\n\n\
                     Proceed with these changes to the system installation? [Y/n]: n\n";
        let found = unused_runtimes(table, "x86_64");
        let found: Vec<_> = found.iter().map(|r| (&*r.name, &*r.branch)).collect();
        assert_eq!(
            found,
            [
                ("org.gnome.Platform", "45"),
                ("org.kde.Platform.Locale", "5.15-22.08")
            ]
        );
        assert!(unused_runtimes("Nothing unused to uninstall\n", "x86_64").is_empty());
        let list = "Name      Version   Rev    Tracking       Publisher   Notes\n\
                    chromium  131.0     3001   latest/stable  canonical✓  disabled\n\
                    chromium  132.0     3010   latest/stable  canonical✓  -\n\
                    core22    20241119  1722   latest/stable  canonical✓  base,disabled\n\
                    mine      1         x1     -              -           disabled,devmode\n\
                    bad;name  1         5      -              -           disabled\n";
        assert_eq!(
            old_snaps(list),
            [("chromium", "3001"), ("core22", "1722"), ("mine", "x1")]
                .map(|(name, revision)| (name.to_owned(), revision.to_owned()))
        );
    }

    #[test]
    fn a_runtime_of_this_account_needs_no_administrator() {
        let (fixture, loc) = catalogue_fixtures::fixture();
        let stop = AtomicBool::new(false);
        for (place, of_system) in [(SYSTEM, true), (USER, false)] {
            let mut c = catalogue_fixtures::catalogue(&loc, &stop);
            let folder = fixture.0.join("45");
            let _ = fs::create_dir(&folder);
            let name = "runtime/org.gnome.Platform/x86_64/45";
            let packages = names(&[place, name]);
            c.package(
                "org.gnome.Platform 45",
                "",
                folder,
                Action::Flatpak,
                packages,
            );
            assert_eq!(c.rules[0].of_system(), of_system);
            assert!(c.rules[0].requires_review());
        }
    }

    #[test]
    fn apt_may_only_remove_what_was_asked_for() {
        let plan = "Reading package lists...\nThe following packages will be REMOVED:\n  a*\n\
                    Purg linux-image-6.8.0-45-generic [6.8.0-45.45]\n\
                    Remv linux-modules-6.8.0-45-generic [6.8.0-45.45]\n";
        assert_eq!(
            would_go(plan),
            [
                "linux-image-6.8.0-45-generic",
                "linux-modules-6.8.0-45-generic"
            ]
        );
    }

    #[test]
    fn a_program_that_hangs_or_fails_has_no_answer() {
        let mut slow = Command::new("/bin/sleep");
        slow.arg("20");
        let late = finish(slow, Duration::from_millis(60)).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert!(finish(Command::new("/bin/false"), Duration::from_secs(9)).is_err());
        let mut text = Command::new("/bin/echo");
        text.arg("words");
        assert_eq!(finish(text, Duration::from_secs(9)).unwrap(), "words\n");
        assert!(answer("no-such-program-here", &[]).is_err());
    }
}
