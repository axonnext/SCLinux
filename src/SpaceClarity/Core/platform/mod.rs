//! What SpaceClarity asks of Linux. Interactive decisions are supplied by the
//! caller.
mod clear;
pub(crate) mod compression;
pub(crate) mod desktop;
pub(crate) mod drives;
mod estimate;
pub(crate) mod files;
pub(crate) mod owner;
mod power;
pub(crate) mod processes;
mod spaces;
pub(crate) mod startup;
pub(crate) mod trash;

pub(crate) use desktop::real as real_path;
pub use desktop::{money, open_folder, open_help, open_licence, steam_uninstall};
pub use drives::{disk_space, drives, local_capacity_drive, seek_penalty, system_drive};
pub(crate) use power::allow_many_open_files;
pub use power::{
    Power, ProcessorTime, idle_seconds, on_ac_power, power, processor_time, work_in_background,
};
pub use spaces::{drive_spaces, known_drive_spaces, late_drive_space};
pub use trash::{TrashItem, TrashRemoval, TrashStatus, delete_trash_items, trash_items};

// Rust's standard library can use these two functions of glibc 2.39, and does
// without them where they are missing. Naming them is enough for an older glibc
// to print a warning whenever a program starts, so they are left out here.
#[cfg(target_env = "gnu")]
std::arch::global_asm!(
    ".weak pidfd_getpid",
    ".hidden pidfd_getpid",
    ".weak pidfd_spawnp",
    ".hidden pidfd_spawnp"
);

/// Asks whether something is still as it was shown, right before it moves.
pub(crate) type Verify = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// An item that can't go to the Trash, because its drive has none for this
/// account. Nothing else ever leads to the question whether it can be deleted.
#[derive(Debug)]
struct NoTrash;
impl std::fmt::Display for NoTrash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This drive has no Trash for your account.")
    }
}
impl std::error::Error for NoTrash {}

pub(crate) fn no_trash_error() -> std::io::Error {
    std::io::Error::other(NoTrash)
}

pub(crate) fn has_no_trash(error: &std::io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<NoTrash>())
}

pub(crate) fn ask_without_trash(
    error: &std::io::Error,
    path: &std::path::Path,
    bytes: u64,
    folder: bool,
    ask: impl FnOnce(&str) -> bool,
) -> bool {
    use crate::Core::{format_bytes, localise::t, spacemap::safe_display};
    if !has_no_trash(error) {
        return false;
    }
    // A misleading, truncated or directionally spoofed path cannot identify
    // an item for a second, irreversible decision.
    let Some(name) = path.to_str() else {
        return false;
    };
    if name.is_empty() || safe_display(name) != name {
        return false;
    }
    let reason = if folder {
        t("This folder can’t be moved to the Trash, because its drive has none for your account.")
    } else {
        t("This file can’t be moved to the Trash, because its drive has none for your account.")
    };
    ask(&format!(
        "{reason}\n\n{name}\n{}  ({bytes} B)\n\n{}",
        format_bytes(bytes),
        t("Permanently delete this item? This cannot be undone.")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, path::Path};

    #[test]
    fn only_a_missing_trash_leads_to_a_question() {
        let path = Path::new("/mnt/data/one.bin");
        for error in [
            io::Error::from_raw_os_error(libc::EXDEV),
            io::Error::from_raw_os_error(libc::EACCES),
            io::Error::from_raw_os_error(libc::ENOSPC),
            io::Error::other(no_trash_error().to_string()),
        ] {
            assert!(!ask_without_trash(&error, path, 10, false, |_| panic!()));
        }
        let none = no_trash_error();
        for invalid in ["", "a\nb", "a\u{202e}b"] {
            let path = Path::new(invalid);
            assert!(!ask_without_trash(&none, path, 10, false, |_| panic!()));
        }
        let long = format!("/mnt/data/{}one.bin", "Archive/".repeat(90));
        assert!(!ask_without_trash(
            &none,
            Path::new(&long),
            64,
            false,
            |message| {
                assert!(message.contains(&long));
                false
            }
        ));
        for folder in [false, true] {
            for answer in [false, true] {
                let given = ask_without_trash(&none, path, 8192, folder, |message| {
                    assert!(message.contains(path.to_str().unwrap()));
                    assert!(message.contains("8192 B"));
                    assert!(message.contains(if folder { "folder" } else { "file" }));
                    assert!(message.contains("cannot be undone"));
                    answer
                });
                assert_eq!(given, answer);
            }
        }
    }
}
