//! The programs that run, as Linux lists them in `/proc`.
use std::{fs, path::Path};

/// A program that runs, with the number of the one that started it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Running {
    pub id: u32,
    pub parent: u32,
    /// The name of its file.
    pub name: String,
}

/// The numbers of all programs that run.
pub(crate) fn numbers(list: &Path) -> Vec<u32> {
    let entries = fs::read_dir(list).into_iter().flatten().flatten();
    let number = |entry: fs::DirEntry| entry.file_name().to_str()?.parse().ok();
    entries.filter_map(number).collect()
}

/// The name that a program gave itself, and the number of the one that
/// started it. The name can have any signs in it, so it is in brackets.
pub(crate) fn status(stat: &str) -> Option<(&str, u32)> {
    let (start, end) = (stat.find('(')?, stat.rfind(')')?);
    let parent = stat.get(end + 1..)?.split_whitespace().nth(1)?;
    Some((stat.get(start + 1..end)?, parent.parse().ok()?))
}

/// The name of the file that a program was started from. Linux cuts the name
/// that programs give themselves after 15 signs.
fn started_as(command: &[u8], own: &str) -> String {
    let first = command.split(|&byte| byte == 0).next().unwrap_or_default();
    let first = String::from_utf8_lossy(first);
    // Chrome's own processes have all of their options in one piece.
    let first = first.split(" --").next().unwrap_or_default();
    let name = first.rsplit('/').next().unwrap_or_default();
    let same = own.len() < 15 || name.starts_with(own);
    if name.is_empty() || !same {
        own.to_owned()
    } else {
        name.to_owned()
    }
}

fn read(list: &Path, id: u32) -> Option<Running> {
    let folder = list.join(id.to_string());
    let stat = String::from_utf8_lossy(&fs::read(folder.join("stat")).ok()?).into_owned();
    let (own, parent) = status(&stat)?;
    let command = fs::read(folder.join("cmdline")).unwrap_or_default();
    Some(Running {
        id,
        parent,
        name: started_as(&command, own),
    })
}

pub(crate) fn running() -> Vec<Running> {
    let list = Path::new("/proc");
    let ids = numbers(list);
    ids.into_iter().filter_map(|id| read(list, id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_read_whatever_the_name_is() {
        assert_eq!(status("7 (firefox) S 1 7 7"), Some(("firefox", 1)));
        assert_eq!(status("7 (a) b (c) R 42 7"), Some(("a) b (c", 42)));
        assert_eq!(status("7 firefox S 1"), None);
    }

    #[test]
    fn a_program_has_the_name_of_its_file() {
        let name = |command: &str, own| started_as(command.as_bytes(), own);
        assert_eq!(
            name("/usr/lib/firefox/firefox\0-new\0", "firefox"),
            "firefox"
        );
        assert_eq!(
            name("/opt/google/chrome/chrome --type=gpu --x", "chrome"),
            "chrome"
        );
        assert_eq!(
            name("/usr/bin/gnome-text-editor\0", "gnome-text-edit"),
            "gnome-text-editor"
        );
        // Something that runs in another program has its own name.
        assert_eq!(
            name("/usr/bin/python3\0app.py\0", "a-very-long-nam"),
            "a-very-long-nam"
        );
        assert_eq!(name("", "kworker/0:1"), "kworker/0:1");
    }

    #[test]
    fn this_program_is_on_the_list() {
        let all = running();
        let own = all.iter().find(|process| process.id == std::process::id());
        assert!(own.is_some_and(|process| process.parent != 0 && !process.name.is_empty()));
    }
}
