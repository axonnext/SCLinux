use super::{DAY, Journal, Reading, Recovery, SYSTEM};

/// Where the second drive of the example is mounted.
pub(super) const DATA: &str = "/mnt/data";

/// Entirely synthetic, including the opening values and post-cleanup baselines.
/// Use the same fictional locations and current drive readings as the scanner.
pub(super) fn sample(now: u64) -> Journal {
    let mut data = Journal {
        days: 365,
        ..Default::default()
    };
    data.devices = crate::Core::health::demo(now);
    let findings = crate::Core::demo::findings();
    let gib = 1u64 << 30;
    let mib = 1u64 << 20;
    let cleanup = now.saturating_sub(8 * DAY);
    for (item, cleared) in
        findings
            .iter()
            .take(5)
            .zip([4 * gib, 2 * gib, 800 * mib, 3 * gib, 2800 * mib])
    {
        let mut receipt = Recovery::new(item, item.bytes);
        receipt.at = cleanup;
        receipt.cleared = cleared;
        receipt.remaining = 0;
        data.receipts.push(receipt);
    }
    for day in (0..=365u64).rev() {
        let at = now.saturating_sub(day * DAY);
        // Use a quieter historical trend with a recent game update and a
        // visible cleanup. Last values agree with the Home screen.
        let noise = (day * 47 % 11) * 62 * mib;
        let growth = day.min(30) * 880 * mib
            + day.saturating_sub(30) * 260 * mib
            + noise
            + if day >= 4 { 8 * gib } else { 0 }
            - if day > 8 { 9 * gib } else { 0 };
        data.observe_drive(at, SYSTEM, 1, 14 * gib + growth, 256 * gib);
        data.observe_drive(at, DATA, 2, 212 * gib + day * 560 * mib + noise, 960 * gib);
        if day > 90 && day != 365 && day % 7 != 0 {
            continue;
        }
        // New container images and a game update came on the same day.
        let games = 24_000_000_000 - if day >= 4 { 3 * gib } else { 0 };
        let var = 11_000_000_000 - if day >= 4 { 5 * gib } else { 0 };
        let home = (108_720_000_000 + games)
            .saturating_sub(day.min(30) * 600 * mib + day.saturating_sub(30) * 140 * mib);
        for (label, path, bytes) in [
            ("home", "/home", home),
            ("var", "/var", var),
            ("opt", "/opt", 52_000_000_000 - day * 75 * mib),
            (
                "usr",
                "/usr",
                39_000_000_000u64.saturating_sub(day * 36 * mib),
            ),
            (
                "Steam library",
                "/mnt/data/SteamLibrary",
                487_000_000_000 - day * 420 * mib,
            ),
            (
                "Footage",
                "/mnt/data/Footage",
                231_000_000_000 - day * 140 * mib,
            ),
        ] {
            // Fictional names, some of them friendlier than a folder's own.
            data.readings.push(Reading {
                at,
                path: path.into(),
                label: label.into(),
                bytes,
                mapped: true,
                literal: false,
            });
        }
        if day <= 30 || matches!(day, 90 | 365) {
            data.frames.push(super::branches::Frame {
                at,
                root: SYSTEM.into(),
                nodes: [
                    ("/home", home),
                    ("/home/demo", home),
                    ("/home/demo/Projects", 46 * gib - day.min(30) * 450 * mib),
                    (
                        "/home/demo/Projects/DemoProject",
                        30 * gib - day.min(30) * 450 * mib,
                    ),
                    (
                        "/home/demo/Projects/DemoProject/target",
                        25 * gib - day.min(30) * 450 * mib,
                    ),
                    ("/home/demo/Videos", 22 * gib - day.min(30) * 150 * mib),
                    ("/home/demo/Games", games),
                    ("/home/demo/Games/Racing", games - 4 * gib),
                    ("/home/demo/Games/Racing/Maps", games - 9 * gib),
                    ("/var", var),
                    ("/var/lib", var - gib),
                    ("/var/lib/docker", var - 3 * gib),
                ]
                .into_iter()
                .map(|(path, bytes)| super::branches::Branch {
                    path: path.into(),
                    bytes,
                    complete: true,
                })
                .collect(),
            });
        }
        for (i, item) in findings.iter().take(5).enumerate() {
            let bytes = if day <= 8 {
                item.bytes * (8 - day) / 8
            } else {
                data.receipts[i]
                    .cleared
                    .saturating_sub(((day - 9) % 30) * 6 * mib)
            };
            data.readings.push(Reading {
                at,
                path: item.rule.path.to_string_lossy().into_owned(),
                label: item.rule.label.clone(),
                bytes,
                mapped: false,
                literal: item.rule.literal_label(),
            });
        }
    }
    data.prune(now);
    data
}
