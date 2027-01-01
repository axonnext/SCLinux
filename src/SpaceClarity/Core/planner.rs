//! Read-only capacity arithmetic. Only indices into a reviewed scan can leave
//! the planner. A hypothetical install, deletion or move has no filesystem API.
use crate::Core::{
    catalog::Action,
    engine::Finding,
    platform::drives::{self, Place},
};
use std::{collections::BTreeSet, path::Path};

pub(crate) const GIB: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Drive {
    pub place: Place,
    pub free: u64,
    pub total: u64,
    // Two places can belong to the same drive. Without knowing that, neither
    // of them can be the one that something is moved to.
    pub volume: Option<String>,
}

/// The drive among these that a path is on. Another one can be mounted in one
/// of its folders.
pub(crate) fn place_of(path: &Path, drives: &[Drive]) -> Option<Place> {
    let places = drives.iter().map(|drive| drive.place);
    let around = places.filter(|place| path.starts_with(place.path()));
    around.max_by_key(|place| place.name().len())
}

pub(crate) fn volume_id(place: Place) -> Option<String> {
    let drives = drives::all();
    let drive = drives.iter().find(|drive| drive.place == place.path())?;
    Some(drive.device.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exclusion {
    ReviewOnly,
    Trashing,
    Unknown,
    Protected,
}

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub index: usize,
    pub bytes: u64,
    pub automatic: bool,
    pub exclusion: Option<Exclusion>,
}

/// What could go from one of these drives.
pub(crate) fn candidates(
    findings: &[Finding],
    drives: &[Drive],
    drive: &Drive,
    trash: bool,
    protected: &BTreeSet<String>,
) -> Vec<Candidate> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for (index, finding) in findings.iter().enumerate() {
        let r = &finding.rule;
        if place_of(&r.path, drives) != Some(drive.place) || !seen.insert(&r.path) {
            continue;
        }
        let bytes = finding.allocated_bytes().unwrap_or(0);
        let exclusion = if !r.action.removes_files()
            || (r.requires_review() && !r.action.is_download())
            || finding.readonly_files() > 0
        {
            Some(Exclusion::ReviewOnly)
        } else if r.action.trashes(trash) {
            Some(Exclusion::Trashing)
        } else if bytes == 0 || bytes > drive.total.saturating_sub(drive.free) {
            Some(Exclusion::Unknown)
        } else if protected.contains(&r.group) {
            Some(Exclusion::Protected)
        } else {
            None
        };
        rows.push(Candidate {
            index,
            bytes,
            exclusion,
            automatic: r.auto_selectable(),
        });
    }
    rows.sort_by_key(|r| {
        (
            r.exclusion.is_some(),
            !r.automatic,
            std::cmp::Reverse(r.bytes),
            r.index,
        )
    });
    rows
}

/// A requested free-space target stays on disk. A planned installation or
/// download consumes its size in addition to the reserve.
pub(crate) fn target(size: u64, reserve: u64, free_only: bool) -> u64 {
    if free_only {
        size.max(reserve)
    } else {
        size.saturating_add(reserve)
    }
}

pub(crate) fn caches_only(rows: &mut Vec<Candidate>, findings: &[Finding]) {
    rows.retain(|row| findings[row.index].rule.action == Action::Cache);
}

/// Use the fewest largest low-risk locations, preferring the smallest single
/// location that covers the remaining gap. Personal data stays manual.
pub(crate) fn suggest(rows: &[Candidate], mut shortfall: u64) -> BTreeSet<usize> {
    let mut eligible: Vec<_> = rows
        .iter()
        .filter(|r| r.exclusion.is_none() && r.automatic)
        .collect();
    eligible.sort_by_key(|r| (r.bytes, r.index));
    let mut result = BTreeSet::new();
    while shortfall > 0 && !eligible.is_empty() {
        let index = eligible
            .partition_point(|r| r.bytes < shortfall)
            .min(eligible.len() - 1);
        let row = eligible.swap_remove(index);
        result.insert(row.index);
        shortfall = shortfall.saturating_sub(row.bytes);
        // When a single row was large enough we're done. Otherwise we popped
        // the last (largest) row and the remainder is still sorted.
    }
    result
}

pub(crate) fn selected_size(rows: &[Candidate], selected: &BTreeSet<usize>) -> u64 {
    rows.iter()
        .filter(|r| r.exclusion.is_none() && selected.contains(&r.index))
        .fold(0u64, |sum, r| sum.saturating_add(r.bytes))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scenario {
    pub add: u64,
    pub delete: u64,
    pub transfer: u64,
    pub destination: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanError {
    Source,
    Destination,
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Projection {
    pub free: u64,
    pub shortfall: u64,
}

/// Manual inputs describe *allocated* GiB on disk. A move consumes exactly the
/// same amount on its destination as it frees on the source. Calculations use
/// original usage, so incoming bytes cannot also be counted as outgoing space.
pub(crate) fn project(
    drives: &[Drive],
    changes: &[Scenario],
    reserve: u64,
) -> Result<Vec<Projection>, PlanError> {
    if drives.len() != changes.len() {
        return Err(PlanError::Destination);
    }
    let mut incoming = vec![0u128; drives.len()];
    for (i, (d, c)) in drives.iter().zip(changes).enumerate() {
        let used = d.total.checked_sub(d.free).ok_or(PlanError::Source)?;
        if u128::from(c.delete) + u128::from(c.transfer) > u128::from(used) {
            return Err(PlanError::Source);
        }
        if c.transfer > 0 {
            let to = c.destination.ok_or(PlanError::Destination)?;
            let other = drives.get(to).ok_or(PlanError::Destination)?;
            if i == to || d.volume.is_none() || other.volume.is_none() || d.volume == other.volume {
                return Err(PlanError::Destination);
            }
            incoming[to] += u128::from(c.transfer);
        }
    }
    drives
        .iter()
        .zip(changes)
        .enumerate()
        .map(|(i, (d, c))| {
            let available = u128::from(d.free) + u128::from(c.delete);
            // The destination must have room to receive the move before any of
            // its own outbound transfers are credited (no impossible cycles).
            if incoming[i] > available {
                return Err(PlanError::Space);
            }
            let free = (available + u128::from(c.transfer) - incoming[i])
                .checked_sub(u128::from(c.add))
                .ok_or(PlanError::Space)? as u64;
            Ok(Projection {
                free,
                shortfall: reserve.saturating_sub(free),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "/";
    const DATA: &str = "/mnt/data";

    fn disk(place: &str, free: u64) -> Drive {
        Drive {
            place: Place::new(place),
            free,
            total: 100,
            volume: Some(place.to_owned()),
        }
    }

    fn system() -> Drive {
        Drive {
            total: 256 * GIB,
            free: 14 * GIB,
            ..disk(SYSTEM, 0)
        }
    }

    /// What could go from the first of these drives.
    fn first(
        items: &[Finding],
        drives: &[Drive],
        trash: bool,
        protected: &BTreeSet<String>,
    ) -> Vec<Candidate> {
        candidates(items, drives, &drives[0], trash, protected)
    }

    #[test]
    fn a_path_is_on_the_drive_that_is_mounted_around_it() {
        let drives = [disk("/", 1), disk("/home", 1), disk("/home/me/big", 1)];
        for (path, place) in [
            ("/usr/lib", "/"),
            ("/home", "/home"),
            ("/homestead", "/"),
            ("/home/me/file", "/home"),
            ("/home/me/big/file", "/home/me/big"),
        ] {
            let found = place_of(Path::new(path), &drives).unwrap();
            assert_eq!(found.name(), place, "{path}");
        }
        assert_eq!(place_of(Path::new("relative"), &drives), None);
        assert_eq!(place_of(Path::new("/usr"), &drives[1..]), None);
    }

    #[test]
    fn goal_context_and_cache_strategy_are_independent() {
        assert_eq!(target(16, 5, false), 21);
        assert_eq!(target(16, 5, true), 16);
        assert_eq!(target(2, 5, true), 5);
        assert_eq!(target(u64::MAX, 1, false), u64::MAX);
        let items = crate::Core::demo::findings();
        let drives = [system(), disk(DATA, 0)];
        let mut rows = first(&items, &drives, false, &BTreeSet::new());
        caches_only(&mut rows, &items);
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|r| items[r.index].rule.action == Action::Cache)
        );
    }

    #[test]
    fn projection_conserves_moves_and_uses_reserve_on_every_volume() {
        let drives = [disk("/", 10), disk("/a", 35), disk("/b", 50)];
        let changes = [
            Scenario {
                transfer: 20,
                destination: Some(1),
                add: 8,
                delete: 2,
            },
            Scenario::default(),
            Scenario {
                transfer: 10,
                destination: Some(1),
                ..Default::default()
            },
        ];
        let p = project(&drives, &changes, 15).unwrap();
        assert_eq!(
            p.iter().map(|v| v.free).collect::<Vec<_>>(),
            vec![24, 5, 60]
        );
        assert_eq!(p[1].shortfall, 10);
    }
    #[test]
    fn projections_reject_aliases_overbooking_and_arithmetic_overflow() {
        let mut drives = [disk(SYSTEM, 10), disk(DATA, 5)];
        let mut changes = [
            Scenario {
                transfer: 12,
                destination: Some(1),
                ..Default::default()
            },
            Scenario::default(),
        ];
        assert_eq!(project(&drives, &changes, 0), Err(PlanError::Space));
        drives[1].volume = drives[0].volume.clone();
        assert_eq!(project(&drives, &changes, 0), Err(PlanError::Destination));
        changes[0].delete = u64::MAX;
        assert_eq!(project(&drives, &changes, 0), Err(PlanError::Source));
    }
    #[test]
    fn suggestion_skips_protected_and_manual_items_and_trims_overshoot() {
        let rows = [10, 8, 4, 20, 50]
            .into_iter()
            .enumerate()
            .map(|(index, bytes)| Candidate {
                index,
                bytes,
                automatic: index != 4,
                exclusion: (index == 3).then_some(Exclusion::Protected),
            })
            .collect::<Vec<_>>();
        assert_eq!(suggest(&rows, 13), BTreeSet::from([0, 2]));
        assert!(suggest(&rows, 0).is_empty());
        assert_eq!(selected_size(&rows, &suggest(&rows, 99)), 22);
    }
    #[test]
    fn stale_review_only_or_system_rules_never_fund_automatic_suggestions() {
        let mut row = crate::Core::demo::findings().remove(0);
        let drives = [system(), disk(DATA, 0)];
        for action in [
            Action::Trash,
            Action::InspectOnly,
            Action::Leftover,
            Action::LauncherProfile,
            Action::System,
            Action::Packages,
        ] {
            row.rule.action = action;
            row.rule.default_selected = true;
            let rows = first(std::slice::from_ref(&row), &drives, false, &BTreeSet::new());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].exclusion, Some(Exclusion::ReviewOnly));
            assert!(!rows[0].automatic);
            assert!(suggest(&rows, 1).is_empty());
        }
    }

    #[test]
    fn only_live_file_removal_can_fund_a_plan() {
        let mut items = crate::Core::demo::findings();
        items.push(items[0].clone());
        let drives = [system(), disk(DATA, 0)];
        let rows = first(&items, &drives, true, &BTreeSet::from(["Temporary".into()]));
        assert!(rows.iter().all(|r| r.index != items.len() - 1));
        for row in &rows {
            let rule = &items[row.index].rule;
            if rule.action.is_download() {
                assert_eq!(row.exclusion, Some(Exclusion::Trashing));
            }
            if matches!(rule.action, Action::Steam(_)) {
                assert_eq!(row.exclusion, Some(Exclusion::ReviewOnly));
            }
            if rule.group == "Temporary" {
                assert_eq!(row.exclusion, Some(Exclusion::Protected));
            }
        }
        // The demo has one saved rule on its second drive. Its matches must
        // never contribute to a suggested cleanup, even with trashing disabled.
        let manual = candidates(&items, &drives, &drives[1], false, &BTreeSet::new());
        assert_eq!(manual.len(), 1);
        assert_eq!(
            items[manual[0].index].rule.group,
            crate::Core::catalog::CUSTOM
        );
        assert_eq!(manual[0].exclusion, Some(Exclusion::ReviewOnly));
        assert!(!manual[0].automatic);
        assert!(first(&items, &[disk("/mnt/other", 0)], false, &BTreeSet::new()).is_empty());
    }
}
