//! Folders that only an administrator can open. The program with those rights
//! reads them like the rest of the drive, and passes on what it found.
use super::{
    BigFile, Mapped, Mapper, Root, Said, Watch,
    walk::{self, Parts, Step},
};
use crate::Core::{
    catalog::LeftOut,
    platform::{
        drives::{self, Extent},
        owner::Owner,
    },
    threads::{Lanes, Plan},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// What the other program has to know to read on where this account can't.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Closed {
    /// The place of the drive, if all of it is mapped.
    pub drive: Option<String>,
    pub folders: Vec<Folder>,
    /// The folders that Settings leaves out.
    pub without: Vec<String>,
}

/// One that wouldn't open.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Folder {
    pub path: String,
    /// Its number on the drive, so that another one can't take its place.
    pub number: u64,
}

/// A folder as it is passed on. Names of files don't repeat its path.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Passed {
    /// So many folders end before this one begins.
    left: u32,
    path: Option<String>,
    bytes: u64,
    files: u64,
    names: Vec<String>,
    sizes: Vec<u64>,
    days: Vec<u32>,
    owners: Vec<u32>,
    /// Files with several names: their place in `names`, and their numbers.
    linked: Vec<(u32, u64, u64)>,
    said: Vec<Said>,
}

/// So many names of files are passed on at a time.
const HANDFUL: usize = 4_000;

impl Passed {
    fn new(part: Mapped, left: u32) -> Self {
        let mut passed = Self {
            left,
            bytes: part.bytes,
            files: part.files,
            said: part.said,
            ..Self::default()
        };
        let linked = part.linked.into_iter();
        passed.linked = linked
            .map(|(at, (drive, number))| (at as u32, drive, number))
            .collect();
        for file in part.largest {
            // Without a path of its own, a folder has no names of files either.
            let name = file.path.rsplit_once('/').map_or("", |(_, name)| name);
            passed.names.push(name.to_owned());
            passed.sizes.push(file.bytes);
            passed.days.push(file.changed);
            passed.owners.push(file.owner.account().unwrap_or(u32::MAX));
        }
        passed.path = part.path;
        passed
    }

    /// `None` if it makes no sense.
    fn part(self) -> Option<Mapped> {
        let count = self.names.len();
        let whole = [self.sizes.len(), self.days.len(), self.owners.len()] == [count; 3]
            && (self.path.is_some() || count == 0)
            && self.linked.iter().all(|(at, ..)| (*at as usize) < count)
            && self.linked.is_sorted_by(|a, b| a.0 < b.0);
        if !whole {
            return None;
        }
        let folder = self.path.as_deref().unwrap_or_default();
        let folder = folder.trim_end_matches('/');
        let rest = self.sizes.into_iter().zip(self.days).zip(self.owners);
        let files = self.names.into_iter().zip(rest);
        let largest = files.map(|(name, ((bytes, changed), owner))| BigFile {
            path: format!("{folder}/{name}"),
            bytes,
            changed,
            owner: Owner::new(owner),
        });
        let largest = largest.collect();
        let linked = self.linked.into_iter();
        Some(Mapped {
            path: self.path,
            bytes: self.bytes,
            files: self.files,
            largest,
            linked: linked
                .map(|(at, drive, number)| (at as usize, (drive, number)))
                .collect(),
            said: self.said,
            closed: None,
        })
    }
}

/// The steps through a folder that was passed on. `None` if they don't add up.
pub(super) fn steps(parts: Vec<Passed>) -> Option<Vec<Step<Mapped>>> {
    let mut steps = Vec::with_capacity(parts.len() * 2);
    let mut open = 0u32;
    for (index, part) in parts.into_iter().enumerate() {
        // Everything is in the first folder.
        if index > 0 && part.left >= open || index == 0 && part.left != 0 {
            return None;
        }
        open -= part.left;
        steps.extend((0..part.left).map(|_| Step::Leave));
        steps.push(Step::Enter(part.part()?));
        open += 1;
    }
    // The first one is left by whoever asked.
    steps.extend((1..open).map(|_| Step::Leave));
    (open > 0).then_some(steps)
}

/// Read these folders and pass on what is in them. `take` gets the place of a
/// folder in the list with each handful. One that it hears nothing about
/// couldn't be read.
pub(crate) fn read(
    closed: Closed,
    cancel: &AtomicBool,
    watch: &Watch,
    mut take: impl FnMut(usize, Vec<Passed>) -> io::Result<()>,
) -> io::Result<()> {
    let drive = closed.drive.as_deref().map(Path::new);
    let extent = drive.map_or_else(Extent::default, drives::extent);
    let without = closed.without.into_iter().map(PathBuf::from).collect();
    let without = LeftOut::of(without);
    let roots = closed.folders.into_iter();
    let roots = roots.map(|folder| (folder.path.into(), Some(folder.number)));
    let roots: Vec<Root> = roots.collect();
    let mapper = Mapper::new(&roots, &extent, cancel, watch, &without);
    let mut media = Lanes::default();
    let lanes: Vec<_> = roots.iter().map(|(path, _)| media.drive(path)).collect();
    walk::walk(&mapper, Plan::new(media.media), &lanes, cancel, |next| {
        for tree in 0..roots.len() {
            let Some(found) = next() else {
                return Err(io::ErrorKind::Interrupted.into());
            };
            if let Ok(parts) = found {
                pass(parts, |some| take(tree, some))?;
            }
        }
        Ok(())
    })
}

fn pass(
    parts: Parts<Mapped>,
    mut take: impl FnMut(Vec<Passed>) -> io::Result<()>,
) -> io::Result<()> {
    let (mut some, mut names, mut left) = (Vec::new(), 0, 0);
    let mut result = Ok(());
    parts.each(|step| match step {
        Step::Leave => left += 1,
        Step::Enter(part) if result.is_ok() => {
            let part = Passed::new(part, std::mem::take(&mut left));
            names += 1 + part.names.len();
            some.push(part);
            if names >= HANDFUL {
                names = 0;
                result = take(std::mem::take(&mut some));
            }
        }
        Step::Enter(_) => {}
    });
    result?;
    take(some)
}
