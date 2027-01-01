//! Drive analysis, cleanup, storage and OS services. The caller supplies any UI decisions.
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) mod activity;
pub(crate) mod administrator;
pub(crate) mod apps;
pub(crate) mod catalog;
pub(crate) mod cli;
pub(crate) mod costs;
pub(crate) mod demo;
pub(crate) mod document;
pub(crate) mod engine;
pub(crate) mod footprint;
pub(crate) mod health;
pub(crate) mod history;
pub(crate) mod localise;
pub(crate) mod planner;
pub(crate) mod platform;
pub(crate) mod spacemap;
pub(crate) mod storage;
pub(crate) mod system;
pub(crate) mod threads;

/// What desktops know SpaceClarity by: its entry in the menu, its icon and its
/// windows.
pub(crate) const APP_ID: &str = "io.github.axonnext.SpaceClarity";

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Where tests put their files. What is among the temporary files of the system
/// can't be cleaned like the files of an account, so that is no place for them.
#[cfg(test)]
pub(crate) fn tests_folder() -> std::path::PathBuf {
    let temporary = std::env::temp_dir().canonicalize().unwrap();
    if !catalog::part_of_system(&temporary) {
        return temporary;
    }
    let own = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tests");
    std::fs::create_dir_all(&own).unwrap();
    own.canonicalize().unwrap()
}

/// A whole number for display, with a comma before every three digits.
pub(crate) fn number(value: u128) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    // A value that rounds to 1024.0 is shown in the next unit, so a size
    // just under 1 MiB reads 1.0 MiB rather than 1024.0 KiB.
    while (size * 10.0).round() >= 10240.0 && unit + 1 < units.len() {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", units[unit])
    }
}
