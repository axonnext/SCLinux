use crate::Core::{
    catalog::{Action, CUSTOM, DEVELOPERS, MODELS, OLD, PROJECTS, Rule, SystemTarget},
    engine::{
        Finding,
        compact::Place,
        duplicates::{Copied, Found},
    },
    spacemap::{BigFile, Folder, SpaceMap},
    storage::Report,
};
use std::path::{Path, PathBuf};

/// The example computer has its system on one drive, and games, films and
/// backups on another one.
const SYSTEM: &str = "/";
pub(crate) const DATA: &str = "/mnt/data";
const HOME: &str = "/home/demo";

pub fn findings() -> Vec<Finding> {
    use Action::*;
    [
        (
            "temp",
            "Temporary",
            "User temporary files",
            "Files last changed at least one day ago.",
            "/tmp",
            Tree,
            true,
            680_000_000,
            1210,
        ),
        (
            "browser",
            "Browsers",
            "Chromium",
            "Cached web content. Your bookmarks and logins are kept.",
            "/home/demo/.cache/chromium/Default/Cache",
            Cache,
            true,
            1_780_000_000,
            4250,
        ),
        (
            "apps",
            "Applications",
            "Discord cache",
            "Downloaded application content that can be rebuilt.",
            "/home/demo/.config/discord/Cache",
            Cache,
            true,
            490_000_000,
            303,
        ),
        (
            "crash",
            "Crash reports",
            "Crash dumps",
            "Diagnostic information from applications that closed unexpectedly.",
            "/home/demo/.cache/drkonqi/crashes",
            Tree,
            true,
            144_000_000,
            3,
        ),
        (
            "gpu",
            "Shader caches",
            "Mesa",
            "Games can recompile shaders after cleanup.",
            "/home/demo/.cache/mesa_shader_cache",
            Cache,
            true,
            2_600_000_000,
            316,
        ),
        (
            "browser-firefox",
            "Browsers",
            "Firefox cache",
            "Cached web content. Your bookmarks and logins are kept.",
            "/home/demo/.cache/mozilla/firefox/demo.default-release/cache2",
            Cache,
            true,
            640_000_000,
            1810,
        ),
        (
            "npm",
            DEVELOPERS,
            "npm",
            "Rebuildable cached files. Close the application to release files in use.",
            "/home/demo/.npm/_cacache",
            Tree,
            false,
            470_000_000,
            872,
        ),
        (
            "rust-incremental",
            PROJECTS,
            "Rust — DemoProject",
            "Unchanged for at least 7 days. The next build takes longer.",
            "/home/demo/Projects/DemoProject/target/debug",
            Tree,
            false,
            3_140_000_000,
            1846,
        ),
        (
            "model",
            MODELS,
            "LM Studio — Granite-Q4",
            "Model weights only. Back up custom models before permanently deleting them.",
            "/home/demo/.lmstudio/models/Demo/Granite-Q4",
            Tree,
            false,
            4_257_000_000,
            1,
        ),
        (
            "custom",
            CUSTOM,
            "*.bak",
            "Review files matching the rules you saved in Settings.",
            "/mnt/data/Exports",
            Tree,
            false,
            250_000_000,
            4,
        ),
        (
            "trash",
            "Trash",
            "Trash",
            "Only checked items will be permanently deleted.",
            "",
            Trash,
            false,
            3_720_000_000,
            117,
        ),
        (
            "steam",
            "Steam games",
            "Example game",
            "Steam manages the uninstall and asks for confirmation.",
            "/home/demo/.local/share/Steam/steamapps/common/Example",
            Steam(1),
            false,
            13_280_000_000,
            1,
        ),
    ]
    .into_iter()
    .map(
        |(id, group, label, detail, path, action, default_selected, bytes, files)| {
            let f = Finding::demo(
                Rule {
                    id: id.into(),
                    running: false,
                    group: group.into(),
                    label: label.into(),
                    detail: detail.into(),
                    path: PathBuf::from(path),
                    action,
                    default_selected,
                    min_age_days: match id {
                        "temp" => 1,
                        "rust-incremental" => 7,
                        _ => 0,
                    },
                    min_bytes: 0,
                    reach: Default::default(),
                },
                bytes,
                files,
            );
            if f.rule.action == Trash {
                f.with_trash_items(trash_items())
            } else {
                f
            }
        },
    )
    .chain(demo_installers())
    .chain(demo_personal())
    .chain(demo_system())
    .chain(demo_old())
    .collect()
}

// Keep these synthetic paths independent of the computer that this runs on.
fn demo_system() -> impl Iterator<Item = Finding> {
    use SystemTarget::*;
    [
        (Apt, 612_000_000, 48),
        (PackageKit, 224_000_000, 16),
        (Snaps, 181_000_000, 5),
        (Coredumps, 318_000_000, 3),
        (Apport, 24_000_000, 4),
        (Temp, 73_000_000, 95),
        (Journal, 905_000_000, 41),
        (Logs, 132_000_000, 87),
    ]
    .into_iter()
    .map(|(target, bytes, files)| {
        let (group, label, place, detail, min_age_days) = target.spec();
        Finding::demo(
            Rule {
                id: format!("system:{place}"),
                running: false,
                group: group.into(),
                label: label.into(),
                detail: detail.into(),
                path: place.into(),
                action: Action::System,
                default_selected: false,
                min_age_days,
                min_bytes: 0,
                reach: Default::default(),
            },
            bytes,
            files,
        )
    })
}

/// What the package managers don't need any more.
fn demo_old() -> impl Iterator<Item = Finding> {
    [
        (
            "Linux 6.8.0-45-generic",
            "An earlier kernel. The one that runs now stays, and so does the newest other one.",
            "/usr/lib/modules/6.8.0-45-generic",
            Action::Packages,
            612_000_000,
            6_940,
        ),
        (
            "chromium (3001)",
            "An earlier version of a Snap app. You can’t go back to it afterwards.",
            "/var/lib/snapd/snaps/chromium_3001.snap",
            Action::Snap,
            178_000_000,
            1,
        ),
        (
            "org.gnome.Platform 45",
            "No Flatpak app uses this runtime. It is downloaded again if an app needs it.",
            "/var/lib/flatpak/runtime/org.gnome.Platform/x86_64/45",
            Action::Flatpak,
            790_000_000,
            23_400,
        ),
    ]
    .into_iter()
    .map(|(label, detail, path, action, bytes, files)| {
        Finding::demo(
            Rule {
                id: format!("old:{path}"),
                running: false,
                group: OLD.into(),
                label: label.into(),
                detail: detail.into(),
                path: path.into(),
                action,
                default_selected: false,
                min_age_days: 0,
                min_bytes: 0,
                reach: Default::default(),
            },
            bytes,
            files,
        )
    })
}

fn demo_installers() -> impl Iterator<Item = Finding> {
    [
        ("blender-4.3-linux-x64.run", 730_000_000),
        ("obs-studio_31.0_amd64.deb", 159_000_000),
        ("code_1.96_amd64.deb", 108_000_000),
        ("inkscape-1.4.x86_64.rpm", 98_000_000),
        ("audacity-3.7.flatpak", 65_000_000),
        ("kicad-9.0_amd64.deb", 60_000_000),
        ("git-2.48_amd64.deb", 57_000_000),
        ("vlc-3.0_amd64.snap", 44_000_000),
        ("python3.13_amd64.deb", 31_000_000),
        ("nodejs-22_amd64.deb", 29_000_000),
        ("7zip-24_amd64.deb", 1_600_000),
    ]
    .into_iter()
    .zip([46, 12, 38, 74, 29, 9, 53, 91, 26, 15, 63])
    .map(|((name, bytes), days)| {
        Finding::demo(
            Rule {
                id: format!("download:{name}"),
                running: false,
                group: "Old installers".into(),
                label: name.into(),
                detail: format!("Added or changed {days} days ago."),
                path: PathBuf::from(format!("{HOME}/Downloads/{name}")),
                action: Action::Installer,
                default_selected: false,
                min_age_days: 7,
                min_bytes: 0,
                reach: Default::default(),
            },
            bytes,
            1,
        )
    })
}

fn demo_personal() -> impl Iterator<Item = Finding> {
    [
        (
            "Field recordings.zip",
            "/home/demo/Downloads/Field recordings.zip",
            "Untouched for 62 days.",
            Action::LargeDownload,
            695_000_000,
            1,
        ),
        (
            "photo-studio-classic",
            "/home/demo/.config/photo-studio-classic",
            "Last changed 145 days ago. Review for saved data.",
            Action::Leftover,
            318_000_000,
            86,
        ),
        (
            "trail-journal",
            "/home/demo/.local/share/trail-journal",
            "Last changed 210 days ago. Review for saved data.",
            Action::Leftover,
            95_000_000,
            18,
        ),
    ]
    .into_iter()
    .map(|(name, path, detail, action, bytes, files)| {
        let (group, min_age_days, mib) = if action == Action::LargeDownload {
            ("Large downloads", 30, 250)
        } else {
            ("Leftover app folders", 90, 50)
        };
        Finding::demo(
            Rule {
                id: format!("{group}:{path}"),
                running: false,
                group: group.into(),
                label: name.into(),
                detail: detail.into(),
                path: path.into(),
                action,
                default_selected: false,
                min_age_days,
                min_bytes: mib << 20,
                reach: Default::default(),
            },
            bytes,
            files,
        )
    })
}

/// The path of a folder or file on an example drive.
fn at(root: &str, place: &str) -> String {
    match place {
        "" => root.to_owned(),
        _ => format!("{}/{place}", root.trim_end_matches('/')),
    }
}

/// The example drives have separate contents. The saved sample document represents an older scan.
pub fn map() -> SpaceMap {
    example_map(
        SYSTEM,
        &[
            ("", 239_000_000_000, 36420),
            ("home", 132_720_000_000, 14917),
            ("home/demo", 132_720_000_000, 14917),
            ("home/demo/Videos", 57_000_000_000, 550),
            ("home/demo/Downloads", 35_000_000_000, 6450),
            ("home/demo/Games", 24_000_000_000, 1300),
            ("home/demo/.cache", 9_000_000_000, 4600),
            ("home/demo/.local", 7_720_000_000, 2017),
            ("home/demo/.local/share", 7_720_000_000, 2017),
            ("home/demo/.local/share/Trash", 3_720_000_000, 117),
            ("opt", 52_000_000_000, 7600),
            ("usr", 39_000_000_000, 10400),
            ("var", 11_000_000_000, 3400),
            ("boot", 180_000_000, 102),
        ],
        &[
            ("home/demo/Videos/Lake footage.mkv", 11_000_000_000),
            ("home/demo/Downloads/Archive.zip", 7_000_000_000),
            ("home/demo/Downloads/Linux-media.iso", 5_700_000_000),
            ("swap.img", 4_100_000_000),
            ("home/demo/Games/Example.pak", 4_000_000_000),
            ("home/demo/Videos/Trail camera.mp4", 3_960_000_000),
            ("home/demo/.local/share/Simulator/World.dat", 2_700_000_000),
            ("var/log/syslog.1", 89_000_000),
            ("var/log/kern.log.1", 52_000_000),
            ("var/log/dpkg.log.1", 30_000_000),
        ],
    )
}

/// A simulated drive map never opens a path on the computer.
pub fn map_for(path: &Path) -> Option<SpaceMap> {
    match path.to_str()? {
        SYSTEM => Some(map()),
        DATA => Some(example_map(
            DATA,
            &[
                ("", 790_000_000_000, 30140),
                ("SteamLibrary", 487_000_000_000, 25130),
                ("SteamLibrary/steamapps", 487_000_000_000, 25130),
                ("Footage", 231_000_000_000, 1035),
                ("Backups", 72_000_000_000, 3975),
            ],
            &[
                ("Footage/Riverside master.mov", 46_200_000_000),
                ("Backups/Archive-03.zip", 25_600_000_000),
                ("SteamLibrary/steamapps/Worlds.pak", 13_000_000_000),
            ],
        )),
        _ => None,
    }
}

/// A folder of an example drive: its path, its size and number of files, and
/// the names and extensions that its own files take in turn.
type Example<'a> = (&'a str, u64, u64, &'a [(&'a str, &'a str)]);

const ON_SYSTEM: [Example; 25] = [
    (
        "home/demo/Videos",
        0,
        0,
        &[("Clip", "mp4"), ("Clip", "mkv"), ("Cover", "jpg")],
    ),
    (
        "home/demo/Videos/Lake house",
        18_000_000_000,
        140,
        &[
            ("Lake house", "mov"),
            ("Lake house", "mp4"),
            ("Sound", "wav"),
        ],
    ),
    (
        "home/demo/Videos/Screen recordings",
        9_000_000_000,
        260,
        &[("Recording", "mp4"), ("Recording", "mkv")],
    ),
    (
        "home/demo/Downloads",
        0,
        0,
        &[
            ("Package", "deb"),
            ("Archive", "zip"),
            ("Manual", "pdf"),
            ("Program", "AppImage"),
            ("Backup", "7z"),
            ("Table", "xlsx"),
            ("Poster", "png"),
        ],
    ),
    (
        "home/demo/Downloads/Photos",
        8_000_000_000,
        2900,
        &[("IMG", "dng"), ("IMG", "jpg"), ("IMG", "heic")],
    ),
    (
        "home/demo/Downloads/Music",
        3_100_000_000,
        420,
        &[("Track", "flac"), ("Track", "mp3")],
    ),
    (
        "home/demo/Games",
        0,
        0,
        &[("level", "pak"), ("voice", "bank")],
    ),
    (
        "home/demo/Games/Example",
        13_000_000_000,
        700,
        &[
            ("level", "pak"),
            ("texture", "ucas"),
            ("voice", "bank"),
            ("game", "so"),
        ],
    ),
    (
        "home/demo/Games/Racing",
        5_500_000_000,
        400,
        &[("track", "pak"), ("engine", "bank"), ("race", "bin")],
    ),
    (
        "home/demo/.cache",
        0,
        0,
        &[
            ("index", "db"),
            ("cache", "bin"),
            ("update", "tmp"),
            ("module", "so"),
            ("session", "log"),
        ],
    ),
    (
        "home/demo/.local/share",
        0,
        0,
        &[
            ("history", "sqlite"),
            ("plugin", "so"),
            ("settings", "json"),
        ],
    ),
    (
        "home/demo/.local/share/Simulator",
        3_100_000_000,
        700,
        &[("region", "dat"), ("terrain", "bin"), ("flight", "log")],
    ),
    (
        "home/demo/.local/share/Trash",
        0,
        0,
        &[
            ("Clip", "mp4"),
            ("Archive", "zip"),
            ("Setup", "run"),
            ("IMG", "jpg"),
        ],
    ),
    (
        "opt",
        0,
        0,
        &[("library", "so"), ("program", "bin"), ("resource", "dat")],
    ),
    (
        "opt/studio",
        21_000_000_000,
        2600,
        &[
            ("library", "so"),
            ("scene", "blend"),
            ("texture", "png"),
            ("studio", "bin"),
            ("sample", "wav"),
        ],
    ),
    (
        "opt/model-viewer",
        12_000_000_000,
        1200,
        &[("model", "onnx"), ("library", "so"), ("mesh", "glb")],
    ),
    (
        "opt/photo-editor",
        9_500_000_000,
        1900,
        &[("library", "so"), ("sample", "tif"), ("editor", "bin")],
    ),
    (
        "opt/office-suite",
        5_500_000_000,
        1700,
        &[("library", "so"), ("suite", "bin"), ("template", "odt")],
    ),
    (
        "usr/lib",
        20_000_000_000,
        5300,
        &[
            ("library", "so"),
            ("module", "ko"),
            ("script", "py"),
            ("archive", "a"),
        ],
    ),
    (
        "usr/share",
        14_000_000_000,
        4800,
        &[
            ("letters", "ttf"),
            ("icon", "svg"),
            ("language", "mo"),
            ("manual", "gz"),
            ("picture", "png"),
        ],
    ),
    (
        "usr/bin",
        5_000_000_000,
        300,
        &[("program", "bin"), ("script", "sh")],
    ),
    (
        "var/lib",
        7_000_000_000,
        1900,
        &[("state", "db"), ("layer", "tar"), ("runtime", "so")],
    ),
    (
        "var/cache",
        3_000_000_000,
        1400,
        &[("package", "deb"), ("index", "bin"), ("package", "rpm")],
    ),
    (
        "var/log",
        1_000_000_000,
        100,
        &[("system", "journal"), ("messages", "log")],
    ),
    (
        "boot",
        0,
        0,
        &[("initrd", "img"), ("module", "mod"), ("config", "cfg")],
    ),
];

const ON_DATA: [Example; 12] = [
    (
        "SteamLibrary/steamapps",
        0,
        0,
        &[("depot", "bin"), ("manifest", "acf")],
    ),
    (
        "SteamLibrary/steamapps/common",
        455_000_000_000,
        24000,
        &[
            ("level", "vpk"),
            ("sound", "wem"),
            ("engine", "so"),
            ("save", "dat"),
        ],
    ),
    (
        "SteamLibrary/steamapps/common/Worlds",
        152_000_000_000,
        6100,
        &[
            ("world", "ucas"),
            ("world", "pak"),
            ("voice", "bank"),
            ("story", "bk2"),
        ],
    ),
    (
        "SteamLibrary/steamapps/common/Harbour City",
        118_000_000_000,
        4200,
        &[("city", "rpf"), ("radio", "bank"), ("script", "dll")],
    ),
    (
        "SteamLibrary/steamapps/common/Deep Field",
        96_000_000_000,
        2700,
        &[("secto", "ba2"), ("voice", "fsb"), ("scene", "bik")],
    ),
    (
        "SteamLibrary/steamapps/common/Northwind Valley",
        47_000_000_000,
        9421,
        &[("valley", "bundle"), ("music", "ogg"), ("texture", "dds")],
    ),
    (
        "SteamLibrary/steamapps/workshop",
        14_000_000_000,
        1100,
        &[("mod", "vpk"), ("mod", "zip"), ("preview", "jpg")],
    ),
    (
        "Footage",
        0,
        0,
        &[
            ("Clip", "mov"),
            ("Clip", "mp4"),
            ("Sound", "wav"),
            ("Still", "jpg"),
        ],
    ),
    (
        "Footage/Raw",
        120_000_000_000,
        610,
        &[("Take", "braw"), ("Take", "mov"), ("Sound", "wav")],
    ),
    (
        "Footage/Exports",
        38_000_000_000,
        90,
        &[("Export", "mp4"), ("Export", "mov")],
    ),
    (
        "Backups",
        0,
        0,
        &[
            ("Backup", "qcow2"),
            ("Archive", "zip"),
            ("Backup", "tar"),
            ("Archive", "7z"),
        ],
    ),
    (
        "Backups/Photo disc",
        9_000_000_000,
        3600,
        &[("IMG", "dng"), ("IMG", "jpg"), ("IMG", "tif")],
    ),
];

/// An example drive with all of its folders.
fn with_folders(path: &Path) -> Option<(SpaceMap, &'static [Example<'static>])> {
    let mut map = map_for(path)?;
    let examples: &[Example] = if map.root == SYSTEM {
        &ON_SYSTEM
    } else {
        &ON_DATA
    };
    let added: Vec<_> = examples
        .iter()
        .filter(|(_, bytes, ..)| *bytes > 0)
        .map(|&(folder, bytes, files, _)| Folder {
            path: at(&map.root, folder),
            bytes,
            files,
            ..Default::default()
        })
        .collect();
    map.folders.extend(added);
    Some((map, examples))
}

/// What a folder got since an earlier scan, in MiB. Without a number, the
/// whole folder is new. One that the example doesn't have was deleted.
type Since = (&'static str, Option<i64>);

/// Earlier scans of the example drives: how many minutes ago they were, and
/// what changed since. The last two weeks and the last 30 days add up to what
/// Space Rewind says about them.
const EARLIER: [(&str, i64, &[Since]); 5] = [
    (SYSTEM, 26, &[]),
    (DATA, 41, &[]),
    (
        SYSTEM,
        20_150,
        &[
            ("home/demo/Games/Example", Some(8_192)),
            ("home/demo/Games/Puzzle box", Some(-3_072)),
            ("home/demo/Downloads/Photos", None),
            ("home/demo/Downloads", Some(-679)),
            ("home/demo/Videos/Lake house", Some(2_048)),
            ("home/demo/.cache", Some(-2_660)),
            ("usr/lib", Some(420)),
        ],
    ),
    (
        SYSTEM,
        43_190,
        &[
            ("home/demo/Games/Example", Some(8_192)),
            ("home/demo/Games/Puzzle box", Some(-3_072)),
            ("home/demo/Downloads/Photos", None),
            ("home/demo/Downloads", Some(3_377)),
            ("home/demo/Videos/Lake house", Some(4_352)),
            ("home/demo/.cache", Some(-2_660)),
            ("usr/lib", Some(920)),
            ("opt/studio", Some(6_350)),
        ],
    ),
    (
        DATA,
        43_205,
        &[
            ("SteamLibrary/steamapps/common/Worlds", Some(12_600)),
            ("Footage/Raw", Some(6_800)),
            ("Footage/Exports", Some(-2_504)),
        ],
    ),
];

/// Whether something is in this folder, or the folder itself.
fn within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Saved scans of the example drives with their names, the newest one first.
pub(crate) fn scans() -> Vec<(String, Report)> {
    let now = chrono::Local::now().fixed_offset();
    let scan = |&(root, minutes, since): &(&str, i64, &[Since])| {
        let (mut map, _) = with_folders(Path::new(root))?;
        map.largest.clear();
        for &(folder, grew) in since {
            let path = at(root, folder);
            let place = map.folders.iter().position(|row| row.path == path);
            let all = place.map_or(0, |place| map.folders[place].bytes as i64);
            let bytes = grew.map_or(all, |grew| grew << 20);
            if place.is_none() {
                map.folders.push(Folder {
                    path: path.clone(),
                    ..Default::default()
                });
            }
            let before = |now: u64| now.checked_add_signed(-bytes).unwrap_or(0);
            for row in &mut map.folders {
                if within(&path, &row.path) {
                    row.bytes = before(row.bytes);
                }
            }
            map.bytes = before(map.bytes);
            map.used_bytes = map.used_bytes.map(before);
            if grew.is_none() {
                map.folders.retain(|row| row.path != path);
            }
        }
        let mut report = Report::new(&[], Some(map));
        report.created = now - chrono::TimeDelta::minutes(minutes);
        Some((format!("{root}{minutes}"), report))
    };
    EARLIER.iter().filter_map(scan).collect()
}

/// An example drive with every file named, like the map after a scan. Files
/// that the short lists leave out get numbered names and made-up sizes, which
/// add up to what is left of their folder.
pub fn atlas(path: &Path) -> Option<SpaceMap> {
    let (mut map, examples) = with_folders(path)?;
    let mut named = Vec::new();
    for &(folder, _, _, names) in examples {
        let folder = at(&map.root, folder);
        let inside = |path: &str| {
            path.rsplit_once('/')
                .is_some_and(|(above, _)| above == folder)
        };
        let row = map.folders.iter().find(|row| row.path == folder)?;
        let (mut bytes, mut files) = (row.bytes, row.files);
        for child in map.folders.iter().filter(|row| inside(&row.path)) {
            bytes -= child.bytes;
            files -= child.files;
        }
        for file in map.largest.iter().filter(|file| inside(&file.path)) {
            bytes -= file.bytes;
            files -= 1;
        }
        // A few large files and many small ones, as in most folders.
        let share = |file: u64| (file as f64 + 8.0).powf(-1.1);
        let all: f64 = (0..files).map(share).sum();
        let mut left = bytes;
        for file in (0..files).rev() {
            let size = match file {
                0 => left,
                _ => ((bytes as f64 * share(file) / all) as u64).min(left),
            };
            left -= size;
            let (name, extension) = names[file as usize % names.len()];
            named.push(BigFile {
                path: format!("{folder}/{name} {:04}.{extension}", file + 1),
                bytes: size,
                ..Default::default()
            });
        }
    }
    map.largest.extend(named);
    map.largest
        .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    let today = crate::Core::spacemap::today();
    for file in &mut map.largest {
        file.changed = today - age(&file.path);
    }
    Some(map)
}

/// How many days ago an example file last changed. Most of a folder is about
/// as old as the rest of it.
fn age(path: &str) -> u32 {
    let usual = [
        ("Footage", 620),
        ("Backups", 560),
        ("Videos", 540),
        ("Pictures", 800),
        ("Downloads", 420),
        ("Documents", 300),
        ("/opt/", 260),
        ("steamapps", 210),
        ("Games", 160),
    ];
    let (_, days) = usual
        .into_iter()
        .find(|(folder, _)| path.contains(folder))
        .unwrap_or(("", 20));
    let spread = path.bytes().fold(7u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    days * (40 + spread % 120) / 100
}

fn example_map(root: &str, entries: &[(&str, u64, u64)], files: &[(&str, u64)]) -> SpaceMap {
    let folders = entries
        .iter()
        .map(|(p, bytes, files)| Folder {
            path: at(root, p),
            bytes: *bytes,
            files: *files,
            ..Default::default()
        })
        .collect();
    let largest: Vec<_> = files
        .iter()
        .map(|(p, bytes)| BigFile {
            path: at(root, p),
            bytes: *bytes,
            ..Default::default()
        })
        .collect();
    SpaceMap {
        truncated: false,
        root: root.into(),
        bytes: entries[0].1,
        files: entries[0].2,
        skipped: 0,
        coverage: Default::default(),
        unreadable: Vec::new(),
        folders,
        system_files: largest
            .iter()
            .filter(|f| crate::Core::spacemap::system_file(root, &f.path))
            .cloned()
            .collect(),
        used_bytes: Some(entries[0].1 + 1_590_000_000),
        largest,
    }
}

/// The drive of the example that a path is on.
pub(crate) fn drive_at(path: &Path) -> crate::Core::platform::drives::Place {
    crate::Core::platform::drives::Place::new(if path.starts_with(DATA) { DATA } else { SYSTEM })
}

/// A number for it.
pub(crate) fn drive_number(path: &Path) -> u64 {
    u64::from(path.starts_with(DATA))
}

/// The accounts of the example.
pub const ACCOUNTS: [&str; 3] = ["root", "syslog", "demo"];

/// The account that owns a file of the example, by its place among them.
pub fn owner(path: &str) -> u32 {
    if within(path, HOME) || within(path, DATA) {
        2
    } else if within(path, "/var/log") {
        1
    } else {
        0
    }
}

/// The example account's own folders, which stay.
pub fn guarded() -> crate::Core::catalog::guarded::Guarded {
    let own = [
        "",
        ".cache",
        ".config",
        ".local/share",
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "Pictures",
        "Videos",
    ];
    let own = own.map(|folder| at(HOME, folder).into());
    crate::Core::catalog::guarded::Guarded::of(&[], &own, &[SYSTEM.into(), DATA.into()])
}

/// Files with the same contents in one of the example's folders, as a search
/// there finds them.
pub fn duplicates(folders: &[&str], least: u64, samples: bool) -> Found {
    let groups: [(u64, u64, &[Copied]); 8] = [
        (
            412,
            8_900_000_000,
            &[
                ("/home/demo/Pictures/Holiday 2024", 610, false),
                ("/mnt/data/Backups/Holiday 2024", 604, false),
            ],
        ),
        (
            0,
            11_000_000_000,
            &[
                ("/home/demo/Videos/Lake footage.mkv", 96, false),
                ("/mnt/data/Footage/Lake footage.mkv", 94, false),
            ],
        ),
        (
            0,
            7_000_000_000,
            &[
                ("/home/demo/Downloads/Archive.zip", 210, false),
                ("/home/demo/Documents/Old laptop/Archive.zip", 203, false),
                ("/mnt/data/Backups/Archive-01.zip", 188, false),
            ],
        ),
        (
            0,
            5_700_000_000,
            &[
                ("/home/demo/Downloads/Linux-media.iso", 47, false),
                ("/home/demo/Downloads/Linux-media (1).iso", 45, false),
            ],
        ),
        (
            0,
            76_000_000,
            &[
                ("/home/demo/Music/Workshop recording.m4a", 320, false),
                ("/home/demo/Desktop/Workshop recording.m4a", 311, false),
            ],
        ),
        (
            0,
            48_300_000,
            &[
                ("/home/demo/Pictures/Camera Roll/IMG_4127.dng", 402, false),
                ("/home/demo/Documents/Cabin album/IMG_4127.dng", 390, false),
                ("/mnt/data/Backups/Photo disc/IMG_4127.dng", 377, true),
            ],
        ),
        (
            0,
            36_000_000,
            &[
                ("/home/demo/Documents/Trail guide.pdf", 130, false),
                ("/home/demo/Downloads/Trail guide.pdf", 129, false),
            ],
        ),
        (
            0,
            240_000,
            &[
                ("/home/demo/Documents/Invoice template.odt", 501, false),
                ("/home/demo/Desktop/Invoice template.odt", 88, false),
            ],
        ),
    ];
    let groups = groups
        .into_iter()
        .filter(|&(_, bytes, _)| bytes >= least)
        .map(|(files, bytes, twins)| {
            let twins = twins.iter().copied().filter(|&(path, ..)| {
                // The system's drive doesn't have the other one's files.
                let drive = if within(path, DATA) { DATA } else { SYSTEM };
                folders
                    .iter()
                    .any(|folder| within(path, folder) && (*folder != SYSTEM || drive == SYSTEM))
            });
            (files, bytes, twins.collect())
        })
        .collect();
    let files = folders
        .iter()
        .map(|folder| match *folder {
            SYSTEM => 96_210,
            DATA => 41_873,
            HOME => 18_432,
            _ => 1_204,
        })
        .sum();
    Found::demo(groups, files, samples)
}

/// Folders on an example drive that could be stored in less space.
pub fn compact(drive: &str, added: &[PathBuf]) -> Vec<Place> {
    let row = |name: &str, path: &str, [bytes, gain, saved]: [u64; 3], locked| {
        // The amounts are for ZSTD. This is what the others usually save.
        let amounts = |usual: u64| [71, 95, 100].map(|part| usual * 10_000 * part);
        Place {
            name: name.into(),
            path: path.into(),
            bytes: bytes * 1_000_000,
            gains: amounts(gain),
            saved: saved * 1_000_000,
            again: amounts(saved),
            locked,
        }
    };
    let mut places = if drive == SYSTEM {
        let game = |name: &str, sizes| {
            let path = at(HOME, &format!("Games/{name}"));
            row(name, &path, sizes, false)
        };
        let program = |name: &str, folder: &str, sizes| row(name, &at("/opt", folder), sizes, true);
        vec![
            game("Example", [13_000, 4_650, 0]),
            game("Racing", [5_500, 40, 1_720]),
            program("Studio", "studio", [21_000, 7_900, 0]),
            program("Model viewer", "model-viewer", [12_000, 4_120, 0]),
            program("Photo editor", "photo-editor", [9_500, 3_380, 0]),
        ]
    } else {
        let game = |name: &str, sizes| {
            let path = at(DATA, &format!("SteamLibrary/steamapps/common/{name}"));
            row(name, &path, sizes, false)
        };
        vec![
            game("Harbour City", [118_000, 33_040, 0]),
            game("Deep Field", [96_000, 28_700, 0]),
            game("Worlds", [152_000, 21_400, 0]),
            game("Northwind Valley", [47_000, 0, 12_600]),
        ]
    };
    for path in added {
        let text = path.to_string_lossy();
        let name = text.rsplit('/').next().unwrap_or(&text);
        // Footage is compressed by the camera already.
        let sizes = if drive == SYSTEM {
            [3_200, 1_900, 0]
        } else {
            [120_000, 0, 0]
        };
        places.push(row(name, &text, sizes, false));
    }
    places
}

/// Synthetic identities only. Demo jobs never open the real Trash.
pub fn trash_items() -> Vec<crate::Core::platform::TrashItem> {
    let mut rows = Vec::new();
    for (name, folder, bytes, is_dir) in [
        (
            "Lake footage - rough cut.mp4",
            "Videos",
            1_430_000_000,
            false,
        ),
        ("Project archives", "Documents", 863_000_000, true),
        ("flight-simulator.run", "Downloads", 504_000_000, false),
        ("Winter photos.zip", "Downloads", 252_000_000, false),
        ("Draft exports", "Pictures", 119_000_000, true),
        ("Workshop recording.m4a", "Music", 76_000_000, false),
        ("Trail guide.pdf", "Documents", 36_000_000, false),
    ] {
        rows.push(crate::Core::platform::TrashItem {
            identity: vec![1, rows.len() as u8],
            name: name.into(),
            original_folder: at(HOME, folder),
            bytes: Some(bytes),
            folder: Some(is_dir),
        });
    }
    for n in 0..110 {
        rows.push(crate::Core::platform::TrashItem {
            identity: vec![2, n],
            name: format!("IMG_{}.jpg", 4020 + u32::from(n)),
            original_folder: at(HOME, "Pictures/Camera Roll"),
            bytes: Some(4_000_000),
            folder: Some(false),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_drives_name_every_file_and_add_up() {
        for drive in [SYSTEM, DATA] {
            let map = atlas(Path::new(drive)).unwrap();
            assert_eq!(map.largest.len() as u64, map.files);
            assert_eq!(map.largest.iter().map(|f| f.bytes).sum::<u64>(), map.bytes);
            assert!(map.largest.is_sorted_by(|a, b| a.bytes >= b.bytes));
            let names: std::collections::HashSet<_> = map.largest.iter().map(|f| &f.path).collect();
            assert_eq!(names.len(), map.largest.len());
            // Every folder holds what its files take up.
            for folder in &map.folders {
                let inside = map.largest.iter().filter(|f| within(&f.path, &folder.path));
                let (bytes, files) = inside.fold((0, 0), |(b, n), f| (b + f.bytes, n + 1));
                let expected = (folder.bytes, folder.files);
                assert_eq!((bytes, files), expected, "{}", folder.path);
            }
            // The short lists still come first.
            let short = map_for(Path::new(drive)).unwrap();
            assert_eq!(map.largest[..3], short.largest[..3]);
            assert_eq!(map.system_files, short.system_files);
        }
        assert_eq!(map().system_files.len(), 1);
        assert!(atlas(Path::new("/mnt/other")).is_none());
    }

    #[test]
    fn every_category_has_an_example() {
        let findings = findings();
        for group in [
            CUSTOM,
            DEVELOPERS,
            MODELS,
            OLD,
            PROJECTS,
            "System leftovers",
        ] {
            let found = findings.iter().any(|found| found.rule.group == group);
            assert!(found, "{group}");
        }
        let mut ids: Vec<_> = findings.iter().map(|found| &found.rule.id).collect();
        let all = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all);
    }
}
