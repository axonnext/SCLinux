//! Pick files or folders from a map by name, size and type. Only the map is
//! searched, so nothing is read from the drive unless an owner is asked for.
use super::{FolderIndex, leaf, owners::Owners, workers};
use crate::Core::spacemap::{SpaceMap, kinds::Kind, purpose::Purpose};
use regex::{Regex, RegexBuilder};
use std::sync::atomic::{AtomicBool, Ordering};

/// Names looked at by one thread in one go.
const BATCH: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Pick {
    /// Files, and also folders if a name is looked for.
    #[default]
    Any,
    Folders,
    Kind(Kind),
    Purpose(Purpose),
    /// One extension, by its position in the map's list of types.
    Type(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Filter {
    pub(super) text: String,
    /// The text is a regular expression.
    pub(super) regex: bool,
    pub(super) least: u64,
    pub(super) most: u64,
    /// Part of the name of the account that owns it.
    pub(super) owner: String,
    pub(super) pick: Pick,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            text: String::new(),
            regex: false,
            least: 0,
            most: u64::MAX,
            owner: String::new(),
            pick: Pick::Any,
        }
    }
}

impl Filter {
    /// Whether the text can be looked for. A regular expression can have
    /// mistakes, also while it is still being typed.
    pub(super) fn valid(&self) -> bool {
        Pattern::new(self).is_some()
    }
}

/// A file or a folder, by its position on the map's own list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    File(u32),
    Folder(u32),
}

impl Hit {
    /// Its path and its size.
    pub(super) fn of(self, map: &SpaceMap) -> Option<(&str, u64)> {
        match self {
            Self::File(row) => map
                .largest
                .get(row as usize)
                .map(|file| (file.path.as_str(), file.bytes)),
            Self::Folder(row) => map
                .folders
                .get(row as usize)
                .map(|folder| (folder.path.as_str(), folder.bytes)),
        }
    }

    fn bytes(self, map: &SpaceMap) -> u64 {
        self.of(map).map_or(0, |(_, bytes)| bytes)
    }
}

/// Something that a regular expression may need. One that needs more is
/// refused, so that no text can take up all of the memory.
const REGEX_ROOM: usize = 2 << 20;

/// What a name has to be like. Capital letters make no difference.
enum Pattern {
    Any,
    Text(Text),
    Regex(Regex),
}

impl Pattern {
    fn new(filter: &Filter) -> Option<Self> {
        if filter.text.trim().is_empty() {
            return Some(Self::Any);
        }
        if !filter.regex {
            return Some(Self::Text(Text::new(&filter.text)));
        }
        let regex = RegexBuilder::new(&filter.text)
            .case_insensitive(true)
            .size_limit(REGEX_ROOM)
            .dfa_size_limit(REGEX_ROOM)
            .build();
        regex.ok().map(Self::Regex)
    }

    fn matches(&self, path: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Text(text) => text.matches(path),
            Self::Regex(regex) => regex.is_match(leaf(path)),
        }
    }
}

/// Part of a name, or a whole name if `*` or `?` is in it. A text with a slash
/// is looked for in the whole path.
struct Text {
    text: String,
    letters: Vec<char>,
    wild: bool,
    path: bool,
}

impl Text {
    fn new(text: &str) -> Self {
        let text = text.trim().to_lowercase().replace('\\', "/");
        Self {
            letters: text.chars().collect(),
            wild: text.contains(['*', '?']),
            path: text.contains('/'),
            text,
        }
    }

    fn matches(&self, path: &str) -> bool {
        let name = if self.path { path } else { leaf(path) };
        if !self.wild && !self.path && name.is_ascii() {
            // Most names need no conversion.
            let (name, text) = (name.as_bytes(), self.text.as_bytes());
            return name
                .windows(text.len())
                .any(|part| part.eq_ignore_ascii_case(text));
        }
        let mut name = name.to_lowercase();
        if self.path {
            name = name.replace('\\', "/");
        }
        if self.wild {
            wild(&self.letters, &name.chars().collect::<Vec<_>>())
        } else {
            name.contains(&self.text)
        }
    }
}

/// Whether the pattern covers the whole name. It never takes longer than the
/// product of the two lengths.
fn wild(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    // The last star, and how much of the name it covers so far.
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&letter) if letter == '?' || letter == name[n] => {
                p += 1;
                n += 1;
            }
            _ => {
                let Some((place, covered)) = star else {
                    return false;
                };
                star = Some((place, covered + 1));
                p = place + 1;
                n = covered + 1;
            }
        }
    }
    pattern[p..].iter().all(|&letter| letter == '*')
}

/// The numbers below `count` that fit, in order.
fn rows(count: usize, stop: &AtomicBool, fits: impl Fn(usize) -> bool + Sync) -> Vec<u32> {
    workers::map(count.div_ceil(BATCH), |batch| {
        let start = batch * BATCH;
        if stop.load(Ordering::Relaxed) {
            return Vec::new();
        }
        (start..count.min(start + BATCH))
            .filter(|&row| fits(row))
            .map(|row| row as u32)
            .collect()
    })
    .concat()
}

/// What the filter lets through in a folder and the folders inside it, the
/// largest first. `None` if it was stopped.
pub(super) fn find(
    map: &SpaceMap,
    index: &FolderIndex,
    owners: Option<&Owners>,
    folder: usize,
    filter: &Filter,
    stop: &AtomicBool,
) -> Option<Vec<Hit>> {
    let pattern = Pattern::new(filter)?;
    let sizes = filter.least..=filter.most;
    // Everything on the drive is in its root, also without a folder's row.
    let within = (folder != index.root).then(|| index.within(folder));
    let mut found = Vec::new();
    // Without a name, folders would only hide the largest files.
    let named = !matches!(pattern, Pattern::Any);
    if filter.pick == Pick::Folders || (filter.pick == Pick::Any && named) {
        let inside = within.as_ref().map(|folders| {
            let mut inside = vec![false; map.folders.len()];
            for &row in folders {
                inside[row] = true;
            }
            inside
        });
        let fits = |row: usize| {
            let candidate = &map.folders[row];
            row != folder
                && row != index.root
                && inside.as_ref().is_none_or(|inside| inside[row])
                && sizes.contains(&candidate.bytes)
                && pattern.matches(&candidate.path)
        };
        found.extend(
            rows(map.folders.len(), stop, fits)
                .into_iter()
                .map(Hit::Folder),
        );
    }
    if filter.pick != Pick::Folders {
        let inside = within.as_ref().map(|folders| {
            let mut inside = vec![false; map.largest.len()];
            for &row in folders {
                for &file in index.files_in(row) {
                    inside[file] = true;
                }
            }
            inside
        });
        let fits = |row: usize| {
            let file = &map.largest[row];
            inside.as_ref().is_none_or(|inside| inside[row])
                && sizes.contains(&file.bytes)
                && match filter.pick {
                    Pick::Kind(kind) => index.types.kind(row) == kind,
                    Pick::Purpose(purpose) => index.types.purpose(row) == purpose,
                    Pick::Type(place) => index.types.of(row) == Some(place),
                    Pick::Any | Pick::Folders => true,
                }
                && pattern.matches(&file.path)
        };
        found.extend(
            rows(map.largest.len(), stop, fits)
                .into_iter()
                .map(Hit::File),
        );
    }
    // Asking for owners takes far longer than everything else, so that comes
    // last, for what is left.
    let owner = filter.owner.trim().to_lowercase();
    if !owner.is_empty() {
        let Some(owners) = owners else {
            return Some(Vec::new());
        };
        if !owners.keep(map, &mut found, &owner, stop) {
            return None;
        }
    }
    // A scan lists its files by size already. Folders and old reports don't.
    let order = |a: &Hit, b: &Hit| {
        let place = |hit: &Hit| match *hit {
            Hit::Folder(row) => (0, row),
            Hit::File(row) => (1, row),
        };
        b.bytes(map)
            .cmp(&a.bytes(map))
            .then_with(|| place(a).cmp(&place(b)))
    };
    if !found.is_sorted_by(|a, b| order(a, b).is_le()) {
        workers::sort(&mut found, order);
    }
    (!stop.load(Ordering::Relaxed)).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::spacemap::{BigFile, Folder};

    #[test]
    fn a_pattern_matches_part_of_a_name_or_all_of_it() {
        for (pattern, path, expected) in [
            ("", "/any", true),
            ("  LAKE ", "/home/Videos/The lake.mkv", true),
            ("videos", "/home/Videos/The lake.mkv", false),
            ("videos/the", "/home/Videos/The lake.mkv", true),
            // A map from Windows is searched with both of its separators.
            (r"videos\the", r"C:\Videos\The lake.mkv", true),
            ("videos/the", r"C:\Videos\The lake.mkv", true),
            ("*.mkv", r"C:\Videos\The lake.mkv", true),
            ("*.mkv", "/home/Videos/The lake.mkv", true),
            ("*.mkv", "/home/Videos/The lake.mkv.txt", false),
            ("the*", "/home/Videos/The lake.mkv", true),
            ("lake*", "/home/Videos/The lake.mkv", false),
            ("?he l*e.mk?", "/home/Videos/The lake.mkv", true),
            ("?", "/home/Videos/ab", false),
            ("*/videos/*", "/home/Videos/ab", true),
            ("ОТЧЁТ", "/home/Мой отчёт.docx", true),
            ("é", "/home/user/CAFÉ", true),
            ("a*b*c", "/aXbXbXc", true),
            ("a*b*c", "/aXbXbX", false),
            ("**", "/x", true),
        ] {
            let filter = Filter {
                text: pattern.into(),
                ..Default::default()
            };
            let found = Pattern::new(&filter).unwrap().matches(path);
            assert_eq!(found, expected, "{pattern} in {path}");
        }
        // Many stars in a long name must not take forever.
        let long: Vec<char> = "a".repeat(4000).chars().collect();
        let stars: Vec<char> = "a*".repeat(40).chars().chain(['b']).collect();
        assert!(!wild(&stars, &long));
    }

    fn sample() -> SpaceMap {
        let folder = |path: &str, bytes| Folder {
            path: path.into(),
            bytes,
            files: 1,
            ..Default::default()
        };
        let file = |path: &str, bytes| BigFile {
            path: path.into(),
            bytes,
            ..Default::default()
        };
        SpaceMap {
            root: "/".into(),
            bytes: 1_000,
            files: 6,
            folders: vec![
                folder("/", 1_000),
                folder("/work", 400),
                folder("/work/node_modules", 300),
                folder("/old", 350),
                folder("/old/node_modules", 340),
            ],
            // Not in order, like some old reports.
            largest: vec![
                file("/work/plan.pdf", 100),
                file("/old/node_modules/film.mkv", 340),
                file("/work/node_modules/film.mp4", 290),
                file("/work/node_modules/readme.md", 10),
                file("/setup.run", 250),
                file("/lost/film.mkv", 10),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_folder_is_searched_with_everything_inside_it() {
        use Hit::{File, Folder};
        let map = sample();
        let index = FolderIndex::new(&map);
        let run = |folder: usize, filter: Filter| {
            find(&map, &index, None, folder, &filter, &AtomicBool::new(false)).unwrap()
        };
        let filter = |text: &str, least, pick| Filter {
            text: text.into(),
            least,
            pick,
            ..Default::default()
        };
        let files = |rows: &[u32]| rows.iter().copied().map(File).collect::<Vec<_>>();
        let folders = |rows: &[u32]| rows.iter().copied().map(Folder).collect::<Vec<_>>();
        let root = index.root;
        assert_eq!(run(root, Filter::default()), files(&[1, 2, 4, 0, 3, 5]));
        assert_eq!(run(root, filter("film", 0, Pick::Any)), files(&[1, 2, 5]));
        let videos = Pick::Kind(Kind::Video);
        assert_eq!(run(root, filter("", 0, videos)), files(&[1, 2, 5]));
        assert_eq!(run(root, filter("", 200, videos)), files(&[1, 2]));
        let mkv = index.types.of(1).unwrap();
        assert_eq!(run(root, filter("", 0, Pick::Type(mkv))), files(&[1, 5]));
        assert_eq!(run(1, Filter::default()), files(&[2, 0, 3]));
        assert_eq!(run(1, filter("*.md", 0, Pick::Any)), files(&[3]));
        assert_eq!(
            run(root, filter("node", 0, Pick::Folders)),
            folders(&[4, 2])
        );
        assert_eq!(run(1, filter("", 0, Pick::Folders)), folders(&[2]));
        assert_eq!(run(root, filter("", 345, Pick::Folders)), folders(&[1, 3]));
        assert!(run(root, filter("nothing", 0, Pick::Any)).is_empty());
        // A name finds folders and files alike, in order of size.
        assert_eq!(
            run(root, filter("m", 100, Pick::Any)),
            [Folder(4), File(1), Folder(2), File(2)]
        );
        assert_eq!(File(4).of(&map), Some(("/setup.run", 250)));
        assert_eq!(Folder(9).of(&map), None);
        // Both limits belong to what is let through.
        let sizes = |least, most| Filter {
            least,
            most,
            ..Default::default()
        };
        assert_eq!(run(root, sizes(100, 290)), files(&[2, 4, 0]));
        assert_eq!(run(root, sizes(10, 10)), files(&[3, 5]));
        assert!(run(root, sizes(300, 200)).is_empty());
        let stop = AtomicBool::new(true);
        assert!(find(&map, &index, None, root, &Filter::default(), &stop).is_none());
    }

    #[test]
    fn a_regular_expression_is_looked_for_in_the_name() {
        let filter = |text: &str| Filter {
            text: text.into(),
            regex: true,
            ..Default::default()
        };
        for (text, path, expected) in [
            ("", "/any", true),
            (r"^img_\d+\.dng$", "/photos/IMG_4127.dng", true),
            (r"^img_\d+\.dng$", "/photos/IMG_4127.dng.tmp", false),
            (r"^img_\d+\.dng$", r"C:\Photos\IMG_4127.dng", true),
            ("photos", "/photos/IMG_4127.dng", false),
            ("(mkv|mp4)$", "/films/Lake.MP4", true),
            ("отчёт", "/home/Мой ОТЧЁТ.docx", true),
            (r"^\w+$", "/home/Café", true),
            (" ", "/home/two words", true),
        ] {
            let found = Pattern::new(&filter(text)).unwrap().matches(path);
            assert_eq!(found, expected, "{text} in {path}");
        }
        for text in ["(", "[a-", "a{5", "*.mkv", r"(\w{200}){200}"] {
            assert!(!filter(text).valid(), "{text}");
        }
        // This would take other engines years.
        let slow = Pattern::new(&filter("(a*)*(a*)*(a*)*b$")).unwrap();
        assert!(!slow.matches(&"a".repeat(5000)));
    }

    #[test]
    fn owners_are_looked_up_once_and_found_by_part_of_their_name() {
        use crate::Core::demo;
        let map = demo::atlas(std::path::Path::new("/")).unwrap();
        let index = FolderIndex::new(&map);
        let owners = Owners::new(&map, true);
        let run = |owner: &str, pick| {
            let filter = Filter {
                owner: owner.into(),
                pick,
                ..Default::default()
            };
            let stop = AtomicBool::new(false);
            find(&map, &index, Some(&owners), index.root, &filter, &stop).unwrap()
        };
        let of = |name: &str| {
            let files = map.largest.iter();
            files
                .filter(|file| demo::ACCOUNTS[demo::owner(&file.path) as usize] == name)
                .count()
        };
        assert!(of("demo") > 1000 && of("syslog") > 0);
        for _ in 0..2 {
            assert_eq!(run(" Demo ", Pick::Any).len(), of("demo"));
            assert_eq!(run("SYS", Pick::Any).len(), of("syslog"));
        }
        assert!(run("nobody", Pick::Any).is_empty());
        let folders = run("syslog", Pick::Folders);
        assert!(!folders.is_empty());
        let logs = |hit: &Hit| hit.of(&map).unwrap().0.starts_with("/var/log");
        assert!(folders.iter().all(logs));
        // Any number of threads finds the same.
        let some = run("demo", Pick::Folders);
        for threads in [1, 8] {
            let owners = Owners::new(&map, true);
            let filter = Filter {
                owner: "demo".into(),
                pick: Pick::Folders,
                ..Default::default()
            };
            let go = AtomicBool::new(false);
            let found = workers::with_threads(threads, || {
                find(&map, &index, Some(&owners), index.root, &filter, &go).unwrap()
            });
            assert_eq!(found, some);
            // Nobody asked about anything that the search leaves out.
            assert_eq!(owners.known(), map.folders.len() - 1);
        }
        // What was found out before a stop isn't asked again.
        let stop = AtomicBool::new(true);
        let filter = Filter {
            owner: "demo".into(),
            ..Default::default()
        };
        let owners = Owners::new(&map, true);
        assert_eq!(
            find(&map, &index, Some(&owners), index.root, &filter, &stop),
            None
        );
        assert_eq!(owners.known(), 0);
        // Nothing is known about the files of another computer.
        let filter = Filter {
            owner: "demo".into(),
            ..Default::default()
        };
        let stop = AtomicBool::new(false);
        let found = find(&map, &index, None, index.root, &filter, &stop).unwrap();
        assert!(found.is_empty());
    }
}
