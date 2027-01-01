use super::{
    catalogue_fixtures::{age, catalogue, fixture},
    *,
};
use std::os::unix::fs::symlink;

fn put(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"fixture").unwrap();
}

#[test]
fn files_that_install_something_are_known_by_their_names() {
    for name in [
        "vim_9.1_amd64.deb",
        "VIM.RPM",
        "driver.run",
        "player.bundle",
        "org.gimp.GIMP.flatpakref",
        "app.snap",
        "setup.exe",
        "vim-9.1-1-x86_64.pkg.tar.zst",
    ] {
        assert!(installer(Path::new(name)), "{name}");
    }
    for name in [
        "backup.deb.txt",
        ".deb",
        "tool.sh",
        "Krita.AppImage",
        "a.tar.zst",
    ] {
        assert!(!installer(Path::new(name)), "{name}");
    }
}

#[test]
fn size_and_age_boundaries() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * DAY);
    assert!(age_ok(now - Duration::from_secs(7 * DAY), now, 7));
    assert!(!age_ok(now - Duration::from_secs(7 * DAY - 1), now, 7));
    assert!(!age_ok(now + Duration::from_secs(1), now, 7));
    assert!(!underneath(
        Path::new("/a/programs2"),
        Path::new("/a/programs")
    ));
    assert!(underneath(
        Path::new("/a/programs/b"),
        Path::new("/a/programs")
    ));
}

#[test]
fn folders_of_linux_itself_are_known() {
    for path in [
        "/",
        "/usr",
        "/usr/share/games",
        "/var/lib",
        "/home",
        "/var/home",
        "/run/media/ann",
        "/run/user/1000",
        "/snap/vlc",
    ] {
        assert!(part_of_system(Path::new(path)), "{path}");
    }
    for path in [
        "/home/ann",
        "/var/home/ann/Films",
        "/run/media/ann/USB",
        "/mnt/data",
        "/media/ann/USB",
        "/srv/films",
        "/data",
    ] {
        assert!(!part_of_system(Path::new(path)), "{path}");
    }
}

#[test]
fn a_place_is_only_trusted_without_links_in_it() {
    let (guard, _) = fixture();
    put(&guard.0.join("real/inside/file"));
    symlink(guard.0.join("real"), guard.0.join("link")).unwrap();
    symlink("file", guard.0.join("real/inside/alias")).unwrap();
    assert!(trusted(&guard.0.join("real/inside/file")));
    for path in [
        "link",
        "link/inside",
        "link/inside/file",
        "real/inside/alias",
        "none",
    ] {
        assert!(!trusted(&guard.0.join(path)), "{path}");
    }
    assert!(!trusted(Path::new("real")) && !trusted(Path::new("/proc/self")));
}

#[test]
fn named_browser_profiles_need_a_real_marker_and_exclude_backups() {
    let (_guard, loc) = fixture();
    let root = loc.usual().config.join("google-chrome");
    for name in [
        "Profile Work",
        "Profile Old",
        "Profile backup 2",
        "Profile Gone",
    ] {
        put(&root.join(name).join("Cache/a"));
        if name != "Profile Gone" {
            put(&root.join(name).join("Preferences"));
        }
    }
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.browsers();
    let paths: Vec<_> = c.rules.iter().map(|rule| &rule.path).collect();
    assert_eq!(paths, [&root.join("Profile Work/Cache")]);
    assert_eq!(c.rules[0].action, Action::Tree);
}

#[test]
fn a_redirected_personal_folder_disqualifies_a_cache_tree() {
    let (_guard, mut loc) = fixture();
    let cache = loc.usual().cache.join("vlc/art");
    put(&cache.join("Pictures/a"));
    loc.personal.push(cache.join("Pictures"));
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.apps();
    assert!(c.rules.is_empty());
}

#[test]
fn only_the_accounts_own_old_things_are_temporary() {
    let (guard, loc) = fixture();
    let folder = guard.0.join("tmp");
    for file in [
        "build/a.o",
        "notes.txt",
        ".X11-unix/X0",
        "systemd-private-1/tmp/a",
        "ssh-1/agent",
        "workspace/project/a",
    ] {
        put(&folder.join(file));
    }
    symlink("/etc", folder.join("etc")).unwrap();
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    c.temporary(&folder, 1, &[folder.join("workspace/project")]);
    let [rule] = &c.rules[..] else {
        panic!("{:?}", c.rules);
    };
    assert_eq!(
        rule.reach.files,
        [folder.join("build"), folder.join("notes.txt")]
    );
    for (path, yes) in [
        ("build/a.o", true),
        ("build/deep/b.o", true),
        ("notes.txt", true),
        ("notes.txt2", false),
        ("workspace/project/a", false),
        ("new/a", false),
    ] {
        assert_eq!(
            accepts_project_file(rule, &folder.join(path)),
            yes,
            "{path}"
        );
    }
    assert!(enters_folder(rule, &folder.join("build")));
    assert!(!enters_folder(rule, &folder.join("ssh-1")));
    assert!(rule.auto_selectable() && rule.weekly());
    // With nothing of this account there, there is nothing to offer.
    let mut c = catalogue(&loc, &stop);
    c.temporary(&folder.join("none"), 1, &[]);
    assert!(c.rules.is_empty());
}

#[test]
fn downloads_limit_installers_to_the_folder_itself_and_skip_links() {
    let (guard, loc) = fixture();
    let root = loc.downloads.clone().unwrap();
    for file in ["setup.deb", "project/nested.deb", "small.txt", "new.rpm"] {
        put(&root.join(file));
    }
    let large = vec![7u8; LARGE_DOWNLOAD as usize / 64];
    let big = |path: PathBuf| {
        use std::io::Write;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        (0..64).for_each(|_| file.write_all(&large).unwrap());
    };
    big(root.join("project/archive.zip"));
    big(root.join("recent.zip"));
    // Most of this one isn't there, so it takes up nothing.
    let hollow = fs::File::create(root.join("hollow.img")).unwrap();
    hollow.set_len(LARGE_DOWNLOAD * 2).unwrap();
    symlink(guard.0.join("outside.deb"), root.join("alias.deb")).unwrap();
    for file in [
        "setup.deb",
        "project/nested.deb",
        "small.txt",
        "project/archive.zip",
        "hollow.img",
    ] {
        age(&root.join(file), 31);
    }
    let stop = AtomicBool::new(false);
    let mut c = catalogue(&loc, &stop);
    // Nothing can be older than the day on which it was made here.
    c.now += Duration::from_secs(31 * DAY + DAY / 2);
    age(&root.join("recent.zip"), 0);
    c.downloads();
    let mut found: Vec<_> = c.rules.iter().map(|r| (&*r.label, r.action)).collect();
    found.sort_by_key(|(name, _)| name.to_string());
    assert_eq!(
        found,
        [
            ("archive.zip", Action::LargeDownload),
            ("new.rpm", Action::Installer),
            ("recent.zip", Action::LargeDownload),
            ("setup.deb", Action::Installer),
        ]
    );
    let rule = c.rules.iter().find(|r| r.label == "archive.zip").unwrap();
    assert_eq!(rule.detail, "Untouched for 31 days.");
    assert!(rule.literal_label() && !rule.default_selected);
    // Today, nobody has kept them for long.
    let mut c = catalogue(&loc, &stop);
    c.downloads();
    assert!(c.rules.is_empty());
}

#[test]
fn a_downloads_folder_that_is_something_else_is_left_alone() {
    let (guard, mut loc) = fixture();
    let stop = AtomicBool::new(false);
    for place in [
        guard.0.clone(),
        guard.0.join("Documents"),
        guard.0.join("Documents/Downloads"),
        loc.usual().cache.clone(),
        PathBuf::from("/usr"),
    ] {
        loc.downloads = Some(place);
        let mut c = catalogue(&loc, &stop);
        c.now += Duration::from_secs(400 * DAY);
        c.downloads();
        assert!(c.rules.is_empty());
    }
}

#[test]
fn names_found_on_disk_are_literal_and_interface_labels_never_match_a_path() {
    for group in LITERAL_GROUPS {
        assert!(literal_group(group));
    }
    for group in ["Applications", "Browsers", SYSTEM, OLD, DEVELOPERS] {
        assert!(!literal_group(group));
    }
    assert_eq!(display_label("a\u{202e}b", true), "a\u{fffd}b");
}

#[test]
fn what_another_program_removes_never_goes_file_by_file() {
    for action in [
        Action::Steam(7),
        Action::DockerCache,
        Action::Packages,
        Action::Flatpak,
        Action::Snap,
    ] {
        assert!(action.handed_over() && action.needs_review());
        assert!(!action.removes_files() && !action.directory() && !action.can_trash());
    }
    for action in [
        Action::Tree,
        Action::Cache,
        Action::System,
        Action::OwnFiles,
    ] {
        assert!(action.removes_files() && !action.handed_over());
    }
    assert!(Action::OwnFiles.trashes(false) && !Action::Installer.trashes(false));
    assert!(Action::Installer.trashes(true) && !Action::System.trashes(true));
}

#[test]
fn a_whole_discovery_has_every_entry_once() {
    let stop = AtomicBool::new(false);
    let found = discover_for_scan(&stop, false, &ScanScope::default()).unwrap();
    let mut ids = HashSet::new();
    for rule in &found.rules {
        assert!(ids.insert(&rule.id), "{}", rule.id);
        assert!(
            rule.path.as_os_str().is_empty() || trusted(&rule.path),
            "{rule:?}"
        );
    }
    assert!(found.rules.iter().any(|rule| rule.action == Action::Trash));
    let weekly = discover_scoped(&stop, true, &ScanScope::default());
    assert!(weekly.iter().all(Rule::weekly));
    for rule in system_places(&stop) {
        assert!(rule.of_system(), "{rule:?}");
    }
}
