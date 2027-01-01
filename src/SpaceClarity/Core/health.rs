//! Local, per-physical-device write observations, and what each drive says
//! about its condition. SMART counters survive reboots. What Linux counts
//! itself requires two readings from one boot. No process inventory,
//! background service, telemetry or network access.
use serde::{Deserialize, Serialize};
mod condition;
mod native;
pub(crate) mod smart;
pub(crate) use condition::{Condition, Kind, Verdict};
const DAY: u64 = 86400;
const MAX_DEVICES: usize = 16;
const MAX_SAMPLES: usize = 224;
const TB: u64 = 1_000_000_000_000;
pub(crate) const MAX_TBW: u32 = 1_000_000;
/// The longest label, in bytes.
const LABEL: usize = 180;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Device {
    pub id: String,
    pub label: String,
    pub tbw: u32,
    #[serde(default)]
    pub kind: Kind,
    /// As of the last reading for which the drive was awake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Condition>,
    samples: Vec<Counter>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Counter {
    at: u64,
    written: u64,
    // Zero means persistent SMART data. Otherwise this is the boot timestamp.
    boot: u64,
    used: Option<u8>,
}
pub(crate) struct Reading {
    pub last: u64,
    pub lifetime: Option<u64>,
    pub used: Option<u8>,
    pub windows: [Option<u64>; 3],
    pub coverage: u64,
    pub days: Option<f64>,
}
impl Device {
    fn sample(&mut self, c: Counter) {
        if let Some(last) = self.samples.last_mut() {
            if c.at < last.at {
                return;
            }
            if c.at == last.at {
                *last = c;
                return;
            }
        }
        self.samples.push(c);
    }
    pub(crate) fn count(&self) -> usize {
        self.samples.len()
    }
    /// Whether something on this drive is mounted at that place. The label
    /// begins with all of them.
    pub(crate) fn holds(&self, place: &str) -> bool {
        let places = self.label.split("   ·   ").next().unwrap_or_default();
        places.split(", ").any(|own| own == place)
    }
    pub(crate) fn latest(&self) -> u64 {
        self.samples.last().map_or(0, |c| c.at)
    }
    pub fn summary(&self, now: u64) -> Option<Reading> {
        let last = self.samples.last()?;
        let mut windows = [None; 3];
        let mut coverage = 0u64;
        let today = crate::Core::storage::local_day(now);
        for pair in self.samples.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            // Never count a counter reset or switch between different sources.
            if (a.boot == 0) != (b.boot == 0)
                || a.boot.abs_diff(b.boot) > 5
                || b.at <= a.at
                || b.at > now
                || a.at < now.saturating_sub(30 * DAY)
            {
                continue;
            }
            let Some(change) = b.written.checked_sub(a.written) else {
                continue;
            };
            coverage = coverage.saturating_add(b.at - a.at);
            let inside = [
                crate::Core::storage::local_day(a.at) == today
                    && crate::Core::storage::local_day(b.at) == today,
                a.at >= now.saturating_sub(7 * DAY),
                true,
            ];
            for (slot, include) in windows.iter_mut().zip(inside) {
                if include {
                    let sum: &mut u64 = slot.get_or_insert(0);
                    *sum = sum.saturating_add(change);
                }
            }
        }
        let lifetime = (last.boot == 0).then_some(last.written);
        let remaining = lifetime.and_then(|written| {
            if self.tbw > 0 {
                Some((u64::from(self.tbw) * TB).saturating_sub(written) as f64)
            } else {
                last.used.filter(|&wear| wear > 0).map(|wear| {
                    written as f64 * f64::from(100u8.saturating_sub(wear)) / f64::from(wear)
                })
            }
        });
        let days = windows[2]
            .filter(|&bytes| bytes > 0 && coverage >= DAY)
            .zip(remaining)
            .map(|(bytes, left)| left * coverage as f64 / (bytes as f64 * DAY as f64));
        Some(Reading {
            last: last.at,
            lifetime,
            used: last.used,
            windows,
            coverage,
            days,
        })
    }
}

pub(crate) fn valid(disks: &[Device]) -> bool {
    disks.len() <= MAX_DEVICES
        && disks.iter().all(|d| {
            d.id.len() == 16
                && d.id.bytes().all(|b| b.is_ascii_hexdigit())
                && d.label.len() <= LABEL
                && !d.label.chars().any(char::is_control)
                && d.tbw <= MAX_TBW
                && d.samples.len() <= MAX_SAMPLES
                && d.samples.windows(2).all(|w| w[0].at < w[1].at)
        })
}
pub(crate) fn merge(disks: &mut Vec<Device>, samples: Vec<Device>) {
    for mut reading in samples {
        if let Some(current) = disks.iter_mut().find(|d| d.id == reading.id) {
            if let Some(c) = reading.samples.pop() {
                current.label = reading.label;
                if reading.kind != Kind::Unknown {
                    current.kind = reading.kind;
                }
                current.sample(c);
                // A drive that is asleep says nothing.
                current.condition = reading.condition.or(current.condition.take());
            }
        } else {
            disks.push(reading);
        }
    }
    disks.sort_by_key(|d| (std::cmp::Reverse(d.latest()), d.label.clone()));
    disks.truncate(MAX_DEVICES);
}

pub(crate) fn prune(disks: &mut Vec<Device>, since: u64, now: u64) {
    let since = since.max(now.saturating_sub(30 * DAY));
    for d in disks.iter_mut() {
        d.samples.retain(|s| (since..=now).contains(&s.at));
        // Keep the first and last samples of each part of a day from one
        // source. Preserve reboot boundaries and monotonic-counter breaks.
        let mut kept = Vec::<Counter>::new();
        for c in d.samples.drain(..) {
            let n = kept.len();
            if n >= 2
                && kept[n - 2].at / DAY == c.at / DAY
                && kept[n - 2..].iter().all(|v| v.boot.abs_diff(c.boot) <= 5)
                && kept[n - 2].written <= kept[n - 1].written
                && kept[n - 1].written <= c.written
                && crate::Core::storage::local_day(kept[n - 2].at)
                    == crate::Core::storage::local_day(c.at)
                && c.at.saturating_add(DAY) < now
            {
                kept.pop();
            }
            kept.push(c);
        }
        kept.drain(..kept.len().saturating_sub(MAX_SAMPLES));
        d.samples = kept;
    }
    disks.retain(|d| !d.samples.is_empty());
}

pub(crate) fn demo(now: u64) -> Vec<Device> {
    let mut disks = Vec::new();
    let ssd = Condition {
        verdict: Verdict::Good,
        temperature: Some(41),
        errors: Some(0),
        hours: Some(6_214),
        starts: Some(1_830),
        spare: Some(100),
        read: Some(102 * TB),
        ..Default::default()
    };
    let disk = Condition {
        verdict: Verdict::Replaced,
        temperature: Some(36),
        errors: Some(0),
        hours: Some(21_460),
        starts: Some(2_907),
        replaced: Some(8),
        waiting: Some(0),
        unreadable: Some(0),
        ..Default::default()
    };
    for (i, (label, tbw, baseline, step, condition)) in [
        ("/   ·   NVMe SSD", 600, 84 * TB, 24_300_000_000, ssd),
        ("/mnt/data   ·   Hard Disk", 0, 23 * TB, 9_400_000_000, disk),
    ]
    .into_iter()
    .enumerate()
    {
        let mut d = Device {
            id: format!("{:016x}", i + 1),
            label: label.into(),
            tbw,
            kind: if i == 0 { Kind::Solid } else { Kind::Disk },
            condition: Some(condition),
            samples: vec![],
        };
        for hours in (0..=30 * 24).rev().step_by(6) {
            d.sample(Counter {
                at: now.saturating_sub(hours * 3600),
                written: baseline - hours * step / 24,
                boot: 0,
                used: (i == 0).then_some(14),
            });
        }
        disks.push(d);
    }
    disks
}

pub(crate) fn sample(at: u64) -> Vec<Device> {
    native::read(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device() -> Device {
        Device {
            id: "5555444433332222".into(),
            label: "/".into(),
            tbw: 600,
            kind: Kind::Solid,
            condition: None,
            samples: vec![],
        }
    }
    #[test]
    fn a_drive_is_known_by_every_place_it_has() {
        let mut d = device();
        d.label = "/, /mnt/Old disk   ·   Samsung SSD /home 990".into();
        assert!(d.holds("/") && d.holds("/mnt/Old disk") && !d.holds("/home"));
        d.label = "Disk 3".into();
        assert!(!d.holds("/"));
    }
    #[test]
    fn a_drive_that_is_asleep_keeps_its_last_condition() {
        let reading = |at, condition| {
            let mut d = device();
            d.condition = condition;
            d.sample(Counter {
                at,
                written: at,
                boot: 7,
                used: None,
            });
            vec![d]
        };
        let warm = Condition {
            verdict: Verdict::Good,
            temperature: Some(38),
            ..Default::default()
        };
        let mut disks = reading(10, None);
        merge(&mut disks, reading(20, Some(warm.clone())));
        assert_eq!(disks[0].condition, Some(warm.clone()));
        merge(&mut disks, reading(30, None));
        assert_eq!((disks[0].count(), &disks[0].condition), (3, &Some(warm)));
        let cold = Condition::default();
        merge(&mut disks, reading(40, Some(cold.clone())));
        assert_eq!(disks[0].condition, Some(cold));
    }
    #[test]
    fn only_comparable_intervals_enter_totals_and_endurance() {
        let mut d = device();
        let now = 100 * DAY;
        for ago in [31u64, 30, 10, 7, 1, 0] {
            d.sample(Counter {
                at: now - ago * DAY,
                written: (100 - ago) * TB,
                boot: 0,
                used: Some(10),
            });
        }
        let summary = d.summary(now).unwrap();
        assert_eq!(summary.windows[1..], [Some(7 * TB), Some(30 * TB)]);
        assert_eq!(summary.coverage, 30 * DAY);
        assert_eq!(summary.days, Some(500.));
        d.tbw = 0;
        assert_eq!(d.summary(now).unwrap().days, Some(900.));
        let mut os = device();
        for (t, written, boot) in [
            (0, 0, 1),
            (10, 12, 1),
            (20, 99, 20),
            (30, 2, 20),
            (40, 4, 20),
        ] {
            os.sample(Counter {
                at: now + t,
                written,
                boot,
                used: None,
            });
        }
        let summary = os.summary(now + 40).unwrap();
        assert_eq!(summary.windows[2], Some(14));
        assert_eq!(summary.coverage, 20);
        assert_eq!(summary.lifetime, None);
        assert_eq!(summary.days, None);
        // A transition to a lifetime counter must not add all lifetime writes to today.
        os.sample(Counter {
            at: now + 45,
            written: 2 * TB,
            boot: 0,
            used: Some(0),
        });
        assert_eq!(os.summary(now + 45).unwrap().windows[2], Some(14));
    }
    #[test]
    fn intervals_crossing_midnight_or_a_rolling_boundary_are_not_apportioned() {
        let mut d = device();
        let midnight = (100 * DAY..102 * DAY)
            .find(|&s| crate::Core::storage::local_day(s) != crate::Core::storage::local_day(s - 1))
            .unwrap();
        let now = midnight + 3600;
        for (at, written) in [
            (now - 30 * DAY - 1, 1),
            (now - 7 * DAY - 1, 100),
            (midnight - 1, 200),
            (midnight + 1, 300),
            (now, 350),
        ] {
            d.sample(Counter {
                at,
                written,
                boot: 0,
                used: Some(3),
            });
        }
        let reading = d.summary(now).unwrap();
        assert_eq!(reading.windows, [Some(50), Some(150), Some(250)]);
        assert_eq!(reading.coverage, 7 * DAY + 1);
    }
    #[test]
    fn writes_follow_the_physical_device_not_its_place() {
        let mut d = device();
        d.sample(Counter {
            at: DAY,
            written: 100,
            boot: 0,
            used: Some(0),
        });
        let mut series = vec![d.clone()];
        let mut moved = device();
        moved.tbw = 0;
        moved.label = "/mnt/data".into();
        moved.sample(Counter {
            at: DAY + 1,
            written: 110,
            boot: 0,
            used: Some(0),
        });
        merge(&mut series, vec![moved]);
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].label, "/mnt/data");
        assert_eq!(series[0].tbw, 600);
        assert_eq!(series[0].summary(DAY + 1).unwrap().windows[2], Some(10));
        d.id = "1111222233334444".into();
        merge(&mut series, vec![d]);
        assert_eq!(series.len(), 2);
        assert!(valid(&series));
        prune(&mut series, DAY + 1, DAY + 2);
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].count(), 1);
    }
}
