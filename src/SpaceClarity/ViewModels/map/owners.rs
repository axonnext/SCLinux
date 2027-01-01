//! Who owns the files and folders of a map. The scan has seen that of each
//! file. Linux is asked about a folder once a search wants to know, and only
//! once for each of them.
use super::Hit;
use crate::Core::{
    demo,
    platform::owner::{self, Account},
    spacemap::SpaceMap,
    threads::{self, Medium},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// How many folders a thread asks about before the number of threads can
/// change.
const BATCH: usize = 32;

/// Nobody has asked yet. No account has such a number.
const UNKNOWN: u64 = u64::MAX;
/// Linux doesn't tell.
const UNREADABLE: u64 = u64::MAX - 1;

pub(super) struct Owners {
    demo: bool,
    /// The account of each folder.
    folders: Vec<AtomicU64>,
    /// What the accounts are called, in small letters.
    names: Mutex<HashMap<Account, String>>,
}

impl Owners {
    pub(super) fn new(map: &SpaceMap, demo: bool) -> Self {
        Self {
            demo,
            folders: (0..map.folders.len())
                .map(|_| AtomicU64::new(UNKNOWN))
                .collect(),
            names: Mutex::default(),
        }
    }

    /// Whose it is, as far as that is known by now.
    fn account(&self, map: &SpaceMap, hit: Hit) -> Option<Account> {
        match hit {
            Hit::Folder(row) => {
                let known = self.folders.get(row as usize)?.load(Ordering::Relaxed);
                Account::try_from(known).ok()
            }
            Hit::File(row) => {
                let file = map.largest.get(row as usize)?;
                if self.demo {
                    Some(demo::owner(&file.path))
                } else {
                    file.owner.account()
                }
            }
        }
    }

    /// Only keep what belongs to an account with this text in its name, which
    /// is in small letters. `false` if it was stopped.
    pub(super) fn keep(
        &self,
        map: &SpaceMap,
        hits: &mut Vec<Hit>,
        text: &str,
        stop: &AtomicBool,
    ) -> bool {
        self.ask(map, hits, stop);
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let accounts = hits.iter().filter_map(|&hit| self.account(map, hit));
        let mut accounts: HashSet<_> = accounts.collect();
        accounts.retain(|&account| self.fits(account, text));
        hits.retain(|&hit| {
            let account = self.account(map, hit);
            account.is_some_and(|account| accounts.contains(&account))
        });
        true
    }

    /// Whether this text is in the name of an account.
    fn fits(&self, account: Account, text: &str) -> bool {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        let name = names.entry(account).or_insert_with(|| {
            if self.demo {
                demo::ACCOUNTS[account as usize].to_owned()
            } else {
                owner::account_name(account).to_lowercase()
            }
        });
        name.contains(text)
    }

    /// Ask Linux about the folders that nobody has asked about yet. How many
    /// threads do that at once follows how fast the drive answers.
    fn ask(&self, map: &SpaceMap, hits: &[Hit], stop: &AtomicBool) {
        let new = hits.iter().filter_map(|&hit| {
            let Hit::Folder(row) = hit else {
                return None;
            };
            let place = self.folders.get(row as usize)?;
            let unknown = place.load(Ordering::Relaxed) == UNKNOWN;
            unknown.then_some((hit.of(map)?.0, place))
        });
        let mut new: Vec<(&str, &AtomicU64)> = new.collect();
        if new.is_empty() {
            return;
        }
        // Neighbours on the drive come one after the other.
        threads::sort(&mut new, |a, b| a.0.cmp(b.0));
        let medium = if self.demo {
            Medium::Memory
        } else {
            Medium::of(Path::new(&map.root))
        };
        let batches: Vec<_> = new.chunks(BATCH).collect();
        threads::map_lanes(
            vec![medium],
            batches.len(),
            |_| 0,
            |batch| {
                for &(path, place) in batches[batch] {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let account = self.look_up(path).map_or(UNREADABLE, u64::from);
                    place.store(account, Ordering::Relaxed);
                }
            },
        );
    }

    /// How many folders somebody has asked about.
    #[cfg(test)]
    pub(super) fn known(&self) -> usize {
        let places = self.folders.iter();
        places
            .filter(|place| place.load(Ordering::Relaxed) != UNKNOWN)
            .count()
    }

    fn look_up(&self, path: &str) -> Option<Account> {
        if self.demo {
            Some(demo::owner(path))
        } else {
            Some(fs::symlink_metadata(path).ok()?.uid())
        }
    }
}
