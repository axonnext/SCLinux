//! What Linux itself leaves behind: packages that were installed already,
//! reports of crashes and old logs. Only files of a known kind in a known
//! place can go, and an administrator has to allow it.
use super::*;

/// The catalogue and cleanup engine share the same target definitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemTarget {
    Apt,
    Dnf,
    Dnf5,
    Zypper,
    Pacman,
    PackageKit,
    Snaps,
    Coredumps,
    Apport,
    Abrt,
    Temp,
    Journal,
    Logs,
}

const PACKAGES: &str =
    "Packages that are installed already. They are downloaded again if they are needed.";
const DUMP: &str = "Deleting dumps removes information used to diagnose crashes.";
const LOGS: &str = "Older than 14 days. They can help to find out what went wrong.";

impl SystemTarget {
    pub(crate) const ALL: [Self; 13] = [
        Self::Apt,
        Self::Dnf,
        Self::Dnf5,
        Self::Zypper,
        Self::Pacman,
        Self::PackageKit,
        Self::Snaps,
        Self::Coredumps,
        Self::Apport,
        Self::Abrt,
        Self::Temp,
        Self::Journal,
        Self::Logs,
    ];

    /// The category, the name, the place, what it is, and the age in days.
    pub(crate) fn spec(self) -> (&'static str, &'static str, &'static str, &'static str, u64) {
        match self {
            Self::Apt => (
                SYSTEM,
                "APT package cache",
                "/var/cache/apt/archives",
                PACKAGES,
                1,
            ),
            Self::Dnf => (SYSTEM, "DNF package cache", "/var/cache/dnf", PACKAGES, 1),
            Self::Dnf5 => (
                SYSTEM,
                "DNF package cache",
                "/var/cache/libdnf5",
                PACKAGES,
                1,
            ),
            Self::Zypper => (
                SYSTEM,
                "Zypper package cache",
                "/var/cache/zypp/packages",
                PACKAGES,
                1,
            ),
            Self::Pacman => (
                SYSTEM,
                "Pacman package cache",
                "/var/cache/pacman/pkg",
                "Older than 30 days. You need an earlier package to undo an update.",
                30,
            ),
            Self::PackageKit => (
                SYSTEM,
                "PackageKit package cache",
                "/var/cache/PackageKit",
                PACKAGES,
                1,
            ),
            Self::Snaps => (
                SYSTEM,
                "Snap package cache",
                "/var/lib/snapd/cache",
                PACKAGES,
                1,
            ),
            Self::Coredumps => (
                SYSTEM,
                "System crash dumps",
                "/var/lib/systemd/coredump",
                DUMP,
                0,
            ),
            Self::Apport => (SYSTEM, "Crash reports (Apport)", "/var/crash", DUMP, 0),
            Self::Abrt => (SYSTEM, "Crash reports (ABRT)", "/var/spool/abrt", DUMP, 0),
            Self::Temp => (
                SYSTEM,
                "System temporary files",
                "/var/tmp",
                "Files last changed at least 30 days ago.",
                30,
            ),
            Self::Journal => (OLD, "System journal", "/var/log/journal", LOGS, 14),
            Self::Logs => (OLD, "Old logs", "/var/log", LOGS, 14),
        }
    }

    /// Which one a rule is for. Everything about it has to match.
    pub(super) fn of(rule: &Rule) -> Option<Self> {
        if rule.action != Action::System {
            return None;
        }
        Self::ALL.into_iter().find(|target| {
            let (group, label, place, _, age) = target.spec();
            rule.group == group
                && rule.label == label
                && rule.path == Path::new(place)
                && rule.min_age_days == age
        })
    }

    /// Whether this file in the place of the target can go.
    pub(crate) fn accepts(self, root: &Path, path: &Path) -> bool {
        let Ok(below) = path.strip_prefix(root) else {
            return false;
        };
        let parts: Option<Vec<&str>> = below
            .components()
            .map(|part| match part {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        let Some(parts) = parts else {
            return false;
        };
        let Some((&name, folders)) = parts.split_last() else {
            return false;
        };
        let ends = |kinds: &[&str]| {
            kinds
                .iter()
                .any(|kind| name.len() > kind.len() && name.ends_with(kind))
        };
        match self {
            Self::Apt => matches!(folders, [] | ["partial"]) && ends(&[".deb"]),
            // Both keep locks beside what they downloaded.
            Self::Dnf | Self::Dnf5 => !folders.is_empty() && !ends(&[".pid", ".lock", "lock"]),
            Self::Zypper => ends(&[".rpm"]),
            Self::Pacman => folders.is_empty() && arch_package(name),
            Self::PackageKit => {
                !folders.is_empty() && (ends(&[".rpm", ".drpm", ".deb"]) || arch_package(name))
            }
            // Each file has the sum of its contents for a name.
            Self::Snaps => {
                folders.is_empty()
                    && name.len() == 96
                    && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            }
            Self::Coredumps => folders.is_empty() && name.starts_with("core."),
            Self::Apport => {
                folders.is_empty() && ends(&[".crash", ".upload", ".uploaded", ".drkonqi"])
            }
            Self::Abrt => folders
                .first()
                .is_some_and(|problem| PROBLEMS.iter().any(|kind| problem.starts_with(kind))),
            Self::Temp => {
                let first = folders.first().unwrap_or(&name);
                !temporary_in_use(first) && !name.starts_with('.')
            }
            // The one that is being written has no sign for its number.
            Self::Journal => {
                matches!(folders, [machine] if machine.len() >= 32)
                    && ((name.contains('@') && ends(&[".journal"])) || ends(&[".journal~"]))
            }
            Self::Logs => {
                !matches!(folders, ["journal", ..]) && !name.starts_with('.') && rotated(name)
            }
        }
    }
}

/// What ABRT begins the names of its reports with.
const PROBLEMS: [&str; 8] = [
    "ccpp-", "oops-", "Python-", "Python3-", "python-", "xorg-", "vmcore-", "Java-",
];

fn arch_package(name: &str) -> bool {
    let name = name.strip_suffix(".sig").unwrap_or(name);
    name.split_once(".pkg.tar")
        .is_some_and(|(start, end)| !start.is_empty() && matches!(end, ".zst" | ".xz" | ".gz" | ""))
}

/// Whether this is an earlier log, which nobody writes to any more. Most are
/// called `syslog.2.gz`, and on other systems `messages-20261224`.
fn rotated(name: &str) -> bool {
    let plain = [".gz", ".xz", ".bz2", ".zst", ".lz4"]
        .iter()
        .find_map(|kind| name.strip_suffix(kind));
    let (name, packed) = (plain.unwrap_or(name), plain.is_some());
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    // Samba has a log for each address, such as `log.192.168.1.5`.
    let counts = |start: &str| !start.rsplit_once('.').is_some_and(|(_, end)| digits(end));
    let numbered = name.rsplit_once('.').is_some_and(|(start, number)| {
        !start.is_empty() && number.len() <= 3 && digits(number) && counts(start)
    });
    let dated = name.rsplit_once('-').is_some_and(|(start, date)| {
        let date = date.strip_suffix(".log").unwrap_or(date);
        !start.is_empty() && matches!(date.len(), 8 | 10) && date.starts_with("20") && digits(date)
    });
    numbered || dated || packed && name.ends_with(".log") || name.ends_with(".old")
}

impl Catalogue<'_> {
    /// Places that this account can't read are listed as well, if they are
    /// there. An administrator can look into them.
    pub(super) fn system(&mut self) {
        for target in SystemTarget::ALL {
            let (group, label, place, detail, age) = target.spec();
            self.add(
                group,
                label,
                detail,
                place.into(),
                Action::System,
                false,
                age,
                0,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(target: SystemTarget, path: &str) -> bool {
        let (_, _, place, ..) = target.spec();
        target.accepts(Path::new(place), &Path::new(place).join(path))
    }

    #[test]
    fn every_place_only_gives_up_files_of_its_own_kind() {
        let journal = "0123456789abcdef0123456789abcdef";
        let old = format!("{journal}/system@00061a-0000.journal");
        let broken = format!("{journal}/user-1000@00061a.journal~");
        let current = format!("{journal}/system.journal");
        let sum = "a1".repeat(48);
        for (target, yes, no) in [
            (
                SystemTarget::Apt,
                vec!["vim_9.1_amd64.deb", "partial/gimp_2.deb"],
                vec!["lock", "partial", "other/vim.deb", ".deb", "../lists/a.deb"],
            ),
            (
                SystemTarget::Dnf,
                vec![
                    "fedora-1a/packages/vim.rpm",
                    "updates-2b/repodata/repomd.xml",
                ],
                vec![
                    "metadata_lock.pid",
                    "updates-2b/download_lock.pid",
                    "fedora.solv",
                ],
            ),
            (
                SystemTarget::Dnf5,
                vec!["fedora-1a/packages/vim.rpm"],
                vec!["fedora-1a/.lock", "a"],
            ),
            (
                SystemTarget::Zypper,
                vec!["repo-oss/x86_64/vim.rpm"],
                vec!["repo-oss/x86_64/vim.txt", ".rpm"],
            ),
            (
                SystemTarget::Pacman,
                vec!["vim-9.1-1-x86_64.pkg.tar.zst", "a-1-1-any.pkg.tar.xz.sig"],
                vec!["download-a1/vim.pkg.tar.zst", "notes.txt", ".pkg.tar.zst"],
            ),
            (
                SystemTarget::PackageKit,
                vec!["41/metadata/updates-41/packages/vim.rpm"],
                vec!["41/metadata/updates-41/repodata/repomd.xml", "vim.rpm"],
            ),
            (
                SystemTarget::Snaps,
                vec![sum.as_str()],
                vec!["a1", "state.json"],
            ),
            (
                SystemTarget::Coredumps,
                vec!["core.vim.1000.a1.77.1700.zst"],
                vec!["vim", "a/core.b"],
            ),
            (
                SystemTarget::Apport,
                vec!["_usr_bin_vim.1000.crash", "_usr_bin_vim.1000.upload"],
                vec![".lock", "kdump_cfg", "202612/vmcore"],
            ),
            (
                SystemTarget::Abrt,
                vec!["ccpp-2026-12-24-08:00:00.1-2/coredump", "oops-1/a/b"],
                vec!["last-ccpp", "other/a", "abrt-db"],
            ),
            (
                SystemTarget::Temp,
                vec!["build/a", "a.txt"],
                vec![
                    "systemd-private-1/tmp/a",
                    ".hidden/a",
                    "flatpak-cache-1/a",
                    "a/.lock",
                ],
            ),
            (
                SystemTarget::Journal,
                vec![old.as_str(), broken.as_str()],
                vec![current.as_str(), "system@1.journal", "a/system@1.journal"],
            ),
            (
                SystemTarget::Logs,
                vec![
                    "syslog.1",
                    "syslog.2.gz",
                    "apt/history.log.12.gz",
                    "messages-20261224",
                    "dnf.log-20261224.xz",
                    "Xorg.0.log.old",
                    "boot.log-20261224",
                ],
                vec![
                    "syslog",
                    "wtmp",
                    "btmp",
                    "lastlog",
                    "Xorg.0.log",
                    "installer/casper-md5check.json",
                    "journal/0123456789abcdef0123456789abcdef/a@1.old",
                    "README",
                    "libvirt/qemu/vm-2.log",
                    "postgresql/postgresql-16-main.log",
                    "samba/log.192.168.1.5",
                    "mysql/mysql-bin.000012",
                    "backup.log.tar.gz",
                ],
            ),
        ] {
            for path in yes {
                assert!(accepts(target, path), "{target:?} {path}");
            }
            for path in no {
                assert!(!accepts(target, path), "{target:?} {path}");
            }
            assert!(!accepts(target, ""));
        }
    }

    #[test]
    fn a_rule_is_only_taken_for_a_target_if_everything_matches() {
        let (_guard, loc) = catalogue_fixtures::fixture();
        let stop = AtomicBool::new(false);
        let mut c = catalogue_fixtures::catalogue(&loc, &stop);
        for target in SystemTarget::ALL {
            let (group, label, place, detail, age) = target.spec();
            let action = Action::System;
            c.seen.clear();
            let Some(rule) = c.add(group, label, detail, place.into(), action, false, age, 0)
            else {
                continue;
            };
            assert_eq!(rule.system_target(), Some(target));
            assert!(rule.requires_review() && !rule.auto_selectable());
            type Change = fn(&mut Rule);
            let changes: [Change; 5] = [
                |rule| rule.action = Action::Tree,
                |rule| rule.group = "Applications".into(),
                |rule| rule.label += "s",
                |rule| rule.min_age_days += 1,
                |rule| rule.path = "/home".into(),
            ];
            for change in changes {
                let mut other = rule.clone();
                change(&mut other);
                assert_eq!(other.system_target(), None);
            }
        }
    }
}
