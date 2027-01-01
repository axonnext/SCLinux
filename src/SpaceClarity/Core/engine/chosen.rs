//! Files and folders that somebody chose on the map go to the Trash.
//! Each has to be as the map has it, so nothing goes that wasn't shown.
use super::*;
use catalog::guarded::Guarded;
use fs_guard::Held;
use whole::{Retired, Transfer, Whole, retire_file};

/// The heading for these on the progress and results pages.
pub(crate) const GROUP: &str = "Disk Atlas";

const LINKED: Explanation = (
    "The file has other names, so removing this one frees nothing.",
    "Hard links are names for the same file. It goes with the last one.",
);

const DIFFERENT: Explanation = (
    "The size isn’t what the map shows.",
    "Scan the drive again to see what is there now.",
);

/// An item as the map has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) path: PathBuf,
    pub(crate) folder: bool,
    pub(crate) bytes: u64,
    /// How many files it is.
    pub(crate) files: u64,
}

/// Move the items to the Trash. Also returns what is no longer there.
pub(crate) fn trash(
    items: &[Item],
    cancel: &Arc<AtomicBool>,
    progress: &Progress,
    confirm: fn(&str) -> bool,
) -> (Outcome, HashSet<PathBuf>) {
    let ask = |item: &Item, error: &io::Error| {
        platform::ask_without_trash(error, &item.path, item.bytes, item.folder, confirm)
    };
    trash_with(
        items,
        &Guarded::new(),
        (cancel, progress),
        trashing::move_file,
        &trashing::move_folder,
        ask,
    )
}

fn trash_with(
    items: &[Item],
    guarded: &Guarded,
    (cancel, progress): (&Arc<AtomicBool>, &Progress),
    transfer: impl Fn(&Path, &Held) -> io::Result<()>,
    transfer_folder: Transfer<'_>,
    ask: impl Fn(&Item, &io::Error) -> bool,
) -> (Outcome, HashSet<PathBuf>) {
    let mut out = Outcome::default();
    let mut gone = HashSet::new();
    let total = items.iter().map(|item| item.files.max(1)).sum();
    progress.prepare([(GROUP, total)]);
    let mut finished = 0;
    // One at a time, because each can lead to a question.
    for item in items {
        let name = item.path.to_string_lossy();
        if stopped(cancel) {
            out.skip(name.into_owned(), CANCELLED);
            continue;
        }
        let leaf = item.path.file_name().unwrap_or_default().to_string_lossy();
        progress.start(GROUP, &safe_display(&leaf));
        let ask = |error: &io::Error| ask(item, error);
        let retired = if guarded.keep(&name, item.folder) {
            Err(GUARD)
        } else if item.folder {
            retire_folder(item, (cancel, progress), transfer_folder, ask)
        } else {
            retire(item, cancel, &transfer, ask)
        };
        match retired {
            Ok(retired) => retired.record(&item.path, &mut out, &mut gone),
            Err(explanation) => out.skip(name.into_owned(), explanation),
        }
        finished += item.files.max(1);
        if !stopped(cancel) {
            progress.finish_location(finished, 0);
        }
    }
    if out.trashed_files > 0 {
        out.messages
            .push(t("{} file(s) moved to the Trash.").replacen(
                "{}",
                &crate::Core::number(out.trashed_files.into()),
                1,
            ));
    }
    (out, gone)
}

fn retire(
    item: &Item,
    cancel: &AtomicBool,
    transfer: impl FnOnce(&Path, &Held) -> io::Result<()>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> Result<Retired, Explanation> {
    let failed = |error: io::Error| trashing::failure(&error, cancel);
    let file = take(&item.path).map_err(failed)?;
    let now = file.stamp();
    if !now.ordinary {
        return Err(CHANGED);
    }
    if now.names > 1 {
        return Err(LINKED);
    }
    if now.bytes != item.bytes {
        return Err(DIFFERENT);
    }
    retire_file(&item.path, &file, cancel, transfer, ask).map_err(failed)
}

fn retire_folder(
    item: &Item,
    (cancel, progress): (&Arc<AtomicBool>, &Progress),
    transfer: Transfer<'_>,
    ask: impl FnOnce(&io::Error) -> bool,
) -> Result<Retired, Explanation> {
    let failed = |error: io::Error| trashing::failure(&error, cancel);
    let (held, folder) = Whole::read(&item.path, None, cancel).map_err(failed)?;
    if !folder.fits(item.files, item.bytes) {
        return Err(DIFFERENT);
    }
    folder
        .retire(held, (cancel, progress), transfer, ask)
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::{super::tests::Fixture, *};

    /// The sizes here are counted in these, as on the drive.
    const BLOCK: usize = 4096;

    fn item(path: PathBuf, folder: bool, blocks: u64, files: u64) -> Item {
        Item {
            path,
            folder,
            bytes: blocks * BLOCK as u64,
            files,
        }
    }

    fn write(path: &Path, length: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7; length * BLOCK]).unwrap();
    }

    /// Everything that the Trash would take ends up in one folder.
    fn run(root: &Path, items: &[Item], full: Option<bool>) -> (Outcome, HashSet<PathBuf>) {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let place = |path: &Path| bin.join(path.file_name().unwrap());
        let file = |path: &Path, _: &Held| match full {
            Some(_) => Err(platform::no_trash_error()),
            None => fs::rename(path, place(path)),
        };
        let folder: Transfer<'_> = &|path, handle, verify| {
            assert!(verify());
            file(path, handle)
        };
        let guarded = Guarded::of(&[root.join("usr")], &[root.join("Documents")], &[]);
        let watch = (&Arc::new(AtomicBool::new(false)), &Progress::default());
        let ask = |_: &Item, _: &io::Error| full.unwrap();
        let result = trash_with(items, &guarded, watch, file, folder, ask);
        let state = watch.1.snapshot();
        assert_eq!(state.finished, state.total);
        result
    }

    #[test]
    fn files_and_folders_go_if_they_are_as_the_map_shows_them() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        write(&root.join("film"), 500);
        write(&root.join("project/a"), 20);
        write(&root.join("project/more/b"), 30);
        write(&root.join("grown"), 90);
        write(&root.join("other/a"), 10);
        let items = [
            item(root.join("film"), false, 500, 1),
            item(root.join("project"), true, 50, 2),
            // The map has other sizes for these two, and this one is gone.
            item(root.join("grown"), false, 80, 1),
            item(root.join("other"), true, 10, 2),
            item(root.join("nothing"), false, 5, 1),
        ];
        let (out, gone) = run(root, &items, None);
        let done = (out.removed, out.trashed_files, out.skipped);
        assert_eq!(done, (3, 3, 3), "{:?}", out.skips);
        assert_eq!((out.trashed_bytes, out.bytes), (550 * BLOCK as u64, 0));
        assert_eq!(gone, [root.join("film"), root.join("project")].into());
        assert!(root.join("bin/project/more/b").exists());
        assert!(root.join("grown").exists() && root.join("other/a").exists());
        let reasons: Vec<_> = out.skips.iter().map(|skip| skip.reason).collect();
        let missing = file_failure(&io::ErrorKind::NotFound.into()).0;
        assert_eq!(reasons, [DIFFERENT.0, DIFFERENT.0, missing]);
    }

    #[test]
    fn what_has_to_stay_is_refused_whatever_the_window_asked_for() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        for name in ["usr/a", "Documents/a", "first", "folder/linked", "folder/b"] {
            write(&root.join(name), 10);
        }
        fs::hard_link(root.join("first"), root.join("second")).unwrap();
        fs::hard_link(root.join("folder/linked"), root.join("third")).unwrap();
        std::os::unix::fs::symlink(root.join("first"), root.join("shortcut")).unwrap();
        let items = [
            item(root.join("usr/a"), false, 10, 1),
            item(root.join("usr"), true, 10, 1),
            item(root.join("Documents"), true, 10, 1),
            item(root.join("first"), false, 10, 1),
            // A folder isn't a file, and the other way round.
            item(root.join("folder"), false, 10, 1),
            item(root.join("third"), true, 10, 1),
            item(root.join("shortcut"), false, 0, 1),
        ];
        let (out, gone) = run(root, &items, None);
        assert_eq!((out.removed, out.skipped), (0, items.len() as u64));
        assert!(gone.is_empty());
        let reasons: Vec<_> = out.skips.iter().map(|skip| skip.reason).collect();
        assert_eq!(reasons[..4], [GUARD.0, GUARD.0, GUARD.0, LINKED.0]);
        // What is in one of these folders can go.
        let inside = item(root.join("Documents/a"), false, 10, 1);
        assert_eq!(run(root, &[inside], None).0.removed, 1);
        // A folder can have a file with another name outside. The map counts it
        // in one of the two places.
        for (blocks, files, removed) in [(30, 2, 0), (10, 0, 0), (20, 2, 2)] {
            let folder = item(root.join("folder"), true, blocks, files);
            assert_eq!(run(root, &[folder], None).0.removed, removed);
        }
        assert!(root.join("third").exists());
    }

    #[test]
    fn an_item_that_cannot_go_to_the_trash_needs_a_yes() {
        for yes in [false, true] {
            let fixture = Fixture::new();
            let root = &fixture.0;
            write(&root.join("film"), 500);
            write(&root.join("project/more/b"), 30);
            let items = [
                item(root.join("film"), false, 500, 1),
                item(root.join("project"), true, 30, 1),
            ];
            let (out, gone) = run(root, &items, Some(yes));
            let expected = if yes {
                (2, 0, 530 * BLOCK as u64)
            } else {
                (0, 2, 0)
            };
            let done = (out.removed, out.skipped, out.bytes);
            assert_eq!(done, expected, "{:?}", out.skips);
            assert_eq!(gone.len(), if yes { 2 } else { 0 });
            assert_eq!(root.join("film").exists(), !yes);
            assert_eq!(root.join("project/more/b").exists(), !yes);
        }
    }

    #[test]
    fn a_stop_leaves_the_rest() {
        let fixture = Fixture::new();
        let root = &fixture.0;
        write(&root.join("a"), 5);
        write(&root.join("b"), 5);
        let stop = Arc::new(AtomicBool::new(false));
        let file = |path: &Path, _: &Held| {
            stop.store(true, Ordering::Relaxed);
            fs::remove_file(path)
        };
        let folder: Transfer<'_> = &|_, _, _| panic!("no folder was chosen");
        let items = ["a", "b"].map(|name| item(root.join(name), false, 5, 1));
        let none = Guarded::of(&[], &[], &[]);
        let watch = (&stop, &Progress::default());
        let (out, gone) = trash_with(&items, &none, watch, file, folder, |_, _| false);
        assert_eq!((out.removed, out.skipped, gone.len()), (1, 1, 1));
        assert_eq!(out.skips[0].reason, CANCELLED.0);
        assert!(root.join("b").exists());
    }
}
