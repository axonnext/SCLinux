use super::*;
use crate::Core::catalog::catalogue_fixtures::{catalogue, fixture};
use std::collections::BTreeSet;

fn put(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"fixture").unwrap();
}

/// What a Chromium profile has, with the parts that must stay.
fn profile(folder: &Path) {
    for file in [
        "Cache/Cache_Data/f_000001",
        "Code Cache/js/index",
        "GPUCache/data_0",
        "DawnWebGPUCache/data_0",
        "Shared Dictionary/cache/index",
        "Shared Dictionary/db",
        "Network/Cookies",
        "Local Storage/leveldb/LOG",
        "IndexedDB/https_a_0.indexeddb.leveldb/LOG",
        "Service Worker/CacheStorage/a/b",
        "Login Data",
        "History",
        "Preferences",
    ] {
        put(&folder.join(file));
    }
}

const PRIVATE: [&str; 8] = [
    "Shared Dictionary/db",
    "Network/Cookies",
    "Local Storage/leveldb/LOG",
    "IndexedDB/https_a_0.indexeddb.leveldb/LOG",
    "Service Worker/CacheStorage/a/b",
    "Login Data",
    "History",
    "Preferences",
];

fn labels(c: &Catalogue<'_>, group: &str) -> BTreeSet<String> {
    let rules = c.rules.iter().filter(|rule| rule.group == group);
    rules.map(|rule| rule.label.clone()).collect()
}

fn paths(c: &Catalogue<'_>, label: &str, root: &Path) -> Vec<String> {
    let of_label = c.rules.iter().filter(|rule| rule.label == label);
    let mut paths: Vec<_> = of_label
        .filter_map(|rule| rule.path.strip_prefix(root).ok())
        .map(|path| path.to_str().unwrap().to_owned())
        .collect();
    paths.sort();
    paths
}

fn covered(c: &Catalogue<'_>, file: &Path) -> bool {
    c.rules.iter().any(|rule| underneath(file, &rule.path))
}

#[test]
fn every_browser_offers_its_caches_and_keeps_what_belongs_to_people() {
    let (_guard, loc) = fixture();
    let usual = loc.usual();
    for (_, name) in CHROMIUM {
        let root = usual.config.join(name);
        profile(&root.join("Default"));
        put(&root.join("GPUPersistentCache/data_0"));
        put(&root.join("component_crx_cache/a"));
        put(&root.join("Crash Reports/pending/a.dmp"));
        put(&root.join("Crash Reports/settings.dat"));
        put(&root.join("Local State"));
        put(&usual.cache.join(name).join("Default/Cache/Cache_Data/a"));
        put(&usual.cache.join(name).join("Profile 2/Code Cache/js/a"));
    }
    for (_, name) in GECKO {
        let root = usual.cache.join(name).join("a1b2.default");
        put(&root.join("cache2/entries/A1"));
        put(&root.join("startupCache/scriptCache.bin"));
        put(&root.join("thumbnails/a.png"));
    }
    for (_, name) in OTHERS {
        put(&usual.cache.join(name).join("a/b"));
    }
    put(&usual
        .home
        .join(".mozilla/firefox/a1b2.default/places.sqlite"));
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.browsers();
    let names = CHROMIUM.iter().chain(&GECKO).chain(&OTHERS);
    let mut expected: BTreeSet<_> = names.map(|(label, _)| *label).collect();
    expected.remove("Thunderbird");
    let found = labels(&c, BROWSERS);
    let found: BTreeSet<_> = found.iter().map(String::as_str).collect();
    assert_eq!(found, expected);
    assert!(found.len() >= 30, "{}", found.len());
    assert_eq!(
        paths(&c, "Naver Whale", &usual.config.join("naver-whale")),
        [
            "Default/Cache",
            "Default/Code Cache",
            "Default/DawnWebGPUCache",
            "Default/GPUCache",
            "Default/Shared Dictionary/cache",
            "GPUPersistentCache",
            "component_crx_cache",
        ]
    );
    assert_eq!(
        paths(&c, "Naver Whale", &usual.cache.join("naver-whale")),
        ["Default/Cache", "Profile 2/Code Cache"]
    );
    assert_eq!(
        paths(&c, "Zen Browser", &usual.cache),
        ["zen/a1b2.default/cache2", "zen/a1b2.default/startupCache"]
    );
    // Nothing that a person has in a browser is in one of these folders.
    for (_, name) in CHROMIUM {
        let root = usual.config.join(name);
        for file in PRIVATE {
            assert!(!covered(&c, &root.join("Default").join(file)), "{file}");
        }
        for file in ["Local State", "Crash Reports/settings.dat"] {
            assert!(!covered(&c, &root.join(file)), "{file}");
        }
    }
    assert!(!covered(&c, &usual.home.join(".mozilla/firefox")));
    let dumps = c.rules.iter().filter(|rule| rule.group == "Crash reports");
    assert_eq!(dumps.count(), CHROMIUM.len());
}

#[test]
fn apps_from_flatpak_and_snap_have_folders_of_their_own() {
    let (guard, mut loc) = fixture();
    let home = guard.0.clone();
    profile(&home.join(".var/app/com.google.Chrome/config/google-chrome/Default"));
    put(&home.join(".var/app/org.mozilla.firefox/cache/mozilla/firefox/a.b/cache2/a"));
    put(&home.join(".var/app/com.mojang.Minecraft/.minecraft/webcache2/GPUCache/a"));
    put(&home.join("snap/chromium/common/.cache/chromium/Default/Cache/a"));
    profile(&home.join("snap/chromium/common/chromium/Default"));
    put(&home.join("snap/discord/220/.config/discord/Code Cache/a"));
    put(&home.join("snap/discord/219/.config/discord/Code Cache/a"));
    std::os::unix::fs::symlink("220", home.join("snap/discord/current")).unwrap();
    std::os::unix::fs::symlink("/", home.join("snap/chromium/current")).unwrap();
    // A folder of somebody's own has the name of a browser.
    put(&home.join("chromium/Default/Cache/source.c"));
    loc.shelves.extend(sandboxes(&home));
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.browsers();
    c.apps();
    assert_eq!(paths(&c, "Google Chrome", &home).len(), 5);
    assert_eq!(
        paths(&c, "Mozilla Firefox", &home),
        [".var/app/org.mozilla.firefox/cache/mozilla/firefox/a.b/cache2"]
    );
    assert_eq!(
        paths(&c, "Minecraft Launcher", &home),
        [".var/app/com.mojang.Minecraft/.minecraft/webcache2/GPUCache"]
    );
    let chromium = paths(&c, "Chromium", &home);
    assert_eq!(chromium.len(), 6, "{chromium:?}");
    assert!(
        chromium
            .iter()
            .all(|path| path.starts_with("snap/chromium/common/"))
    );
    // Only the version in use is looked into.
    assert_eq!(
        paths(&c, "Discord", &home),
        ["snap/discord/220/.config/discord/Code Cache"]
    );
}

#[test]
fn every_app_offers_its_caches_and_keeps_what_belongs_to_people() {
    let (_guard, loc) = fixture();
    let usual = loc.usual();
    let mut roots = Vec::new();
    for (_, name) in WEB_APPS {
        let root = usual.config.join(name);
        profile(&root);
        profile(&root.join("Partitions/one"));
        roots.extend([root.join("Partitions/one"), root]);
    }
    for (_, place, path) in WEB_VIEWS {
        let root = usual.folder(place).join(path);
        profile(&root.join("Default"));
        roots.push(root.join("Default"));
    }
    for (_, place, path) in FOLDERS.iter().chain(&REPORTS) {
        put(&usual.folder(*place).join(path).join("a"));
    }
    for file in [
        "TelegramDesktop/tdata/user_data/media_cache/0/0A",
        "TelegramDesktop/tdata/user_data#2/cache/0/0A",
        "TelegramDesktop/tdata/D877F783D5D3EF8C/maps",
        "TelegramDesktop/tdata/key_datas",
    ] {
        put(&usual.data.join(file));
    }
    put(&usual
        .home
        .join(".xwechat/radium/web/profiles/a/Code Cache/a"));
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.browsers();
    c.apps();
    let found = labels(&c, APPLICATIONS);
    let mut expected: BTreeSet<_> = WEB_APPS.iter().map(|(label, _)| *label).collect();
    let others = WEB_VIEWS.iter().chain(&FOLDERS).chain(&REPORTS);
    expected.extend(others.map(|(label, ..)| *label));
    let found: BTreeSet<_> = found.iter().map(String::as_str).collect();
    assert_eq!(found, expected);
    assert!(found.len() > 70, "{}", found.len());
    for root in roots {
        for file in ["Cache/Cache_Data/f_000001", "Shared Dictionary/cache/index"] {
            assert!(covered(&c, &root.join(file)), "{root:?}/{file}");
        }
        for file in PRIVATE {
            assert!(!covered(&c, &root.join(file)), "{root:?}/{file}");
        }
    }
    for (file, listed) in [
        ("tdata/user_data/media_cache/0/0A", true),
        ("tdata/user_data#2/cache/0/0A", true),
        ("tdata/D877F783D5D3EF8C/maps", false),
        ("tdata/key_datas", false),
    ] {
        let file = usual.data.join("TelegramDesktop").join(file);
        assert_eq!(covered(&c, &file), listed, "{file:?}");
    }
    for rule in &c.rules {
        let logs = REPORTS
            .iter()
            .any(|(_, place, path)| rule.path == usual.folder(*place).join(path));
        assert_eq!(rule.min_age_days, if logs { REPORT_DAYS } else { 0 });
        assert!(rule.default_selected);
    }
}

#[test]
fn music_that_was_saved_for_offline_use_stays() {
    let (_guard, loc) = fixture();
    let root = loc.usual().cache.join("spotify");
    for file in [
        "Data/00/a.file",
        "Storage/00/song.file",
        "Browser/Cache/Cache_Data/a",
        "Default/GPUCache/a",
        "Default/Login Data",
    ] {
        put(&root.join(file));
    }
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.apps();
    assert_eq!(paths(&c, "Spotify streaming cache", &root), ["Data"]);
    assert_eq!(
        paths(&c, "Spotify", &root),
        ["Browser/Cache", "Default/GPUCache"]
    );
    for file in ["Storage/00/song.file", "Default/Login Data"] {
        assert!(!covered(&c, &root.join(file)));
    }
}

#[test]
fn only_the_folder_of_an_updater_is_taken_for_one() {
    let (_guard, loc) = fixture();
    for file in [
        "notes-updater/pending/Notes-2.0.AppImage",
        "mine-updater/other/a",
        "-updater/pending/a",
        "updater/pending/a",
    ] {
        put(&loc.usual().cache.join(file));
    }
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.apps();
    let found = paths(&c, "Old app updates", &loc.usual().cache);
    assert_eq!(found, ["notes-updater"]);
    assert!(
        c.rules
            .iter()
            .all(|r| !r.default_selected && r.min_age_days == 7)
    );
}

#[test]
fn programs_with_known_names_are_recognised_while_they_run() {
    let labels = CHROMIUM
        .iter()
        .chain(&GECKO)
        .chain(&OTHERS)
        .chain(&WEB_APPS);
    for (label, _) in labels.filter(|(label, _)| !matches!(*label, "Ulaa" | "Antares SQL")) {
        assert!(!processes(label).is_empty(), "{label}");
    }
    assert!(processes("Notepad").is_empty());
    let (_guard, loc) = fixture();
    put(&loc.usual().config.join("Slack/GPUCache/a"));
    put(&loc.usual().cache.join("vlc/art/a"));
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.apps();
    mark_running(&mut c.rules, &HashSet::from(["slack".to_owned()]));
    let running: Vec<_> = c
        .rules
        .iter()
        .map(|r| (r.label.as_str(), r.running))
        .collect();
    assert_eq!(running, [("Slack", true), ("VLC media player", false)]);
}
