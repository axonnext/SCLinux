//! What Linux tells about folders and processes. Nothing is read from the
//! memory of a process, and no file is opened.
use super::{Counters, ListedProcess, Observation, ProcessReading, inventory::Roots};
use crate::Core::{
    administrator,
    engine::fs_guard,
    platform::{desktop::Folders, drives, processes, real_path},
};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

/// Folders of the system that grow while it is used.
const GROWING: [&str; 4] = ["/opt", "/var/cache", "/var/lib", "/var/log"];
/// Folders in which packages put their files. Those in `/usr` have a folder
/// for each package, or one that all of them share.
const INSTALLED: [&str; 9] = [
    "/etc",
    "/opt",
    "/usr/bin",
    "/usr/lib",
    "/usr/lib64",
    "/usr/libexec",
    "/usr/local",
    "/usr/share",
    "/var/lib",
];

pub(super) fn roots(media: bool) -> Roots {
    let mut result = Roots::default();
    let mut places = Vec::new();
    match Folders::find() {
        Ok(folders) => {
            let apart = [folders.home.join(".var/app"), folders.home.join("snap")];
            let personal = ["Downloads", "Videos"].into_iter().filter(|_| media);
            places.extend(personal.filter_map(|kind| folders.personal(kind)));
            places.extend([folders.cache, folders.config, folders.data]);
            places.extend(apart);
        }
        Err(error) => {
            result.partial = true;
            result.issues.push(Observation {
                reason: "The home folder could not be found.".into(),
                code: error.raw_os_error(),
                ..Default::default()
            });
        }
    }
    let system = if media { &GROWING[..] } else { &INSTALLED[..] };
    places.extend(system.iter().map(PathBuf::from));
    for place in places {
        // Few computers have all of them, and some are links to another one.
        let Ok(path) = fs::canonicalize(&place).map(|path| real_path(&path)) else {
            continue;
        };
        if result.paths.contains(&path) || !path.is_dir() {
            continue;
        }
        let issue = if !fs_guard::regular_absolute(&path)
            || path.as_os_str().len() > super::MAX_PATH
            || !drives::on_local_drive(&path)
        {
            "This folder is not on a drive of this computer."
        } else if result
            .paths
            .iter()
            .any(|other| path.starts_with(other) || other.starts_with(&path))
        {
            "This location overlaps another watched folder."
        } else {
            result.paths.push(path);
            continue;
        };
        result.partial = true;
        result.issues.push(Observation {
            location: path.to_string_lossy().into_owned(),
            reason: issue.into(),
            ..Default::default()
        });
    }
    result
}

/// What is in the brackets and behind them in the state of a process: the name
/// that it gave itself, its signs and when it was started.
fn state(stat: &str) -> Option<(&str, u32, u64)> {
    /// Places behind the name.
    const FLAGS: usize = 6;
    const STARTED: usize = 19;
    let (start, end) = (stat.find('(')?, stat.rfind(')')?);
    let mut fields = stat.get(end + 1..)?.split_whitespace();
    let flags = fields.nth(FLAGS)?.parse().ok()?;
    let started = fields.nth(STARTED - FLAGS - 1)?.parse().ok()?;
    Some((stat.get(start + 1..end)?, flags, started))
}

/// How many bytes a process had Linux write to drives, without those of files
/// that were deleted before.
fn written(io: &str) -> Option<u64> {
    let value = |name: &str| -> Option<u64> {
        let line = io.lines().find_map(|line| line.strip_prefix(name))?;
        line.trim().parse().ok()
    };
    let cancelled = value("cancelled_write_bytes:").unwrap_or(0);
    Some(value("write_bytes:")?.saturating_sub(cancelled))
}

fn process(pid: u32) -> ProcessReading {
    let lost = |error: io::Error| {
        let reason = if error.kind() == io::ErrorKind::PermissionDenied {
            "Only an administrator can see what this process writes."
        } else {
            "The process could not be read. It may have closed."
        };
        (reason, error.raw_os_error())
    };
    let folder = Path::new("/proc").join(pid.to_string());
    let started = || {
        let stat = fs::read(folder.join("stat")).map_err(lost)?;
        let started = state(&String::from_utf8_lossy(&stat)).map(|(.., started)| started);
        started.ok_or(("Linux did not report when this process started.", None))
    };
    let first = started()?;
    let io = fs::read_to_string(folder.join("io")).map_err(lost)?;
    let written =
        written(&io).ok_or(("Linux did not report what this process has written.", None))?;
    let program = fs::read_link(folder.join("exe")).ok();
    // Another process can have the same number by now.
    if started()? != first {
        return Err(("The process could not be read. It may have closed.", None));
    }
    let label = super::process_label(pid, program.as_deref());
    let label = label.strip_suffix(" (deleted)").unwrap_or(&label);
    Ok((first, label.to_owned(), written))
}

pub(super) struct Listing(std::vec::IntoIter<u32>);

impl Listing {
    fn open() -> io::Result<Self> {
        let list = Path::new("/proc");
        fs::read_dir(list)?;
        Ok(Self(processes::numbers(list).into_iter()))
    }
}

impl Iterator for Listing {
    type Item = io::Result<ListedProcess>;

    fn next(&mut self) -> Option<Self::Item> {
        /// It is a part of Linux itself and no program.
        const KERNEL: u32 = 0x0020_0000;
        loop {
            let pid = self.0.next()?;
            let Ok(stat) = fs::read(format!("/proc/{pid}/stat")) else {
                // It has ended since the list was made.
                continue;
            };
            let stat = String::from_utf8_lossy(&stat);
            match state(&stat) {
                Some((_, flags, _)) if flags & KERNEL != 0 => (),
                Some((name, ..)) => return Some(Ok((pid, name.to_owned()))),
                None => return Some(Ok((pid, String::new()))),
            }
        }
    }
}

/// What a process has written, with its number, when it was started and its
/// name.
pub(crate) type Written = (u32, u64, String, u64);

/// The same for every program that runs. Only an administrator can read all.
pub(crate) fn all_written() -> Vec<Written> {
    let list = Listing::open().into_iter().flatten().flatten();
    let read = |(pid, _)| {
        let (started, label, bytes) = process(pid).ok()?;
        Some((pid, started, label, bytes))
    };
    list.filter_map(read).collect()
}

pub(super) fn counters(
    sampler: &mut super::Sampler<Listing>,
    previous: &Counters,
    cancel: &AtomicBool,
) -> Counters {
    let deadline = Instant::now() + super::TICK / 2;
    let mut found = sampler.poll_detailed(
        previous,
        cancel,
        || {
            super::check(cancel)?;
            Listing::open()
        },
        |source| source.next().transpose(),
        process,
        || Instant::now() >= deadline,
        super::PROCESS_BUDGET,
    );
    if !found.failures.is_empty() {
        with_administrator(&mut found, administrator::written());
    }
    found
}

/// Fill in what only an administrator could read.
fn with_administrator(found: &mut Counters, all: Vec<Written>) {
    let mut all: HashMap<_, _> = all
        .into_iter()
        .map(|(pid, started, label, bytes)| (pid, (started, label, bytes)))
        .collect();
    let rows = &mut found.rows;
    found.failures.retain(|(pid, ..)| match all.remove(pid) {
        Some((started, label, bytes)) => {
            rows.insert((*pid, started), (label, bytes));
            false
        }
        None => true,
    });
    found.unreadable = found.failures.len() as u64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_of_a_process_is_read_whatever_its_name_is() {
        let fields = "S 1 7 7 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 1 0 8812 9 10";
        assert_eq!(
            state(&format!("7 (a) b (c) {fields}")),
            Some(("a) b (c", 4_194_560, 8812))
        );
        assert_eq!(state("7 (short) S 1 7"), None);
        assert_eq!(state("nothing"), None);
        let io =
            "rchar: 9\nwchar: 8\nread_bytes: 7\nwrite_bytes: 4096\ncancelled_write_bytes: 96\n";
        assert_eq!(written(io), Some(4000));
        assert_eq!(
            written("write_bytes: 1\ncancelled_write_bytes: 2\n"),
            Some(0)
        );
        assert_eq!(written("wchar: 8\n"), None);
    }

    #[test]
    fn this_program_and_folders_of_this_computer_are_found() {
        let pid = std::process::id();
        let (started, label, _) = process(pid).unwrap();
        assert!(!label.is_empty());
        let stop = AtomicBool::new(false);
        let found = counters(
            &mut super::super::Sampler::new(),
            &Counters::default(),
            &stop,
        );
        assert!(found.rows.contains_key(&(pid, started)));
        assert!(all_written().iter().any(|process| process.0 == pid));
        for media in [false, true] {
            let roots = roots(media);
            assert!(roots.paths.iter().any(|path| path.starts_with("/var")));
            let apart = |path: &PathBuf| {
                let others = roots.paths.iter().filter(|other| *other != path);
                !others.into_iter().any(|other| path.starts_with(other))
            };
            assert!(roots.paths.iter().all(apart));
        }
        // No kernel thread is a program. The second process is one of them.
        let second = fs::read_to_string("/proc/2/comm").unwrap_or_default();
        if second.trim() == "kthreadd" {
            assert!(Listing::open().unwrap().flatten().all(|(pid, _)| pid != 2));
        }
    }

    #[test]
    fn an_administrator_fills_in_what_was_denied() {
        let denied = (
            "Only an administrator can see what this process writes.",
            Some(13),
        );
        let mut found = Counters {
            unreadable: 2,
            failures: vec![(8, "one".into(), denied), (9, "two".into(), denied)],
            ..Default::default()
        };
        with_administrator(
            &mut found,
            vec![(9, 70, "two".into(), 4096), (10, 71, "x".into(), 1)],
        );
        assert_eq!(found.unreadable, 1);
        assert_eq!(found.failures[0].0, 8);
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[&(9, 70)], ("two".to_owned(), 4096));
    }
}
