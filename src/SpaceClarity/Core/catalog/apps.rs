//! Programs and games on a drive, whose files could be stored in less space,
//! and the places where programs are.
use super::*;

/// A game or program, by its name and folder.
type Installed = (String, PathBuf);

/// Folders whose own folders are games, by the names that launchers use.
const GAME_FOLDERS: [&str; 6] = [
    "Games",
    "Epic Games",
    "GOG Games",
    "Heroic",
    "Lutris",
    "itch",
];

/// Games and programs that are installed on a drive. What the package manager
/// put into `/usr` is left out.
pub(crate) fn installed_folders(drive: Place, stop: &AtomicBool) -> Vec<Installed> {
    let on_drive = |path: &Path| Place::of(path) == Some(drive);
    let Ok(loc) = Locations::find() else {
        return Vec::new();
    };
    let mut games = Vec::new();
    for root in steam::roots(&loc) {
        games.extend(steam::installed(&root, stop));
    }
    let mut folders = Vec::new();
    for place in [drive.path(), loc.home()] {
        children(place, true, stop, &mut folders);
    }
    let data = &loc.usual().data;
    for place in [
        PathBuf::from("/opt"),
        "/var/lib/flatpak/app".into(),
        data.join("flatpak/app"),
        data.join("JetBrains/Toolbox/apps"),
        data.join("bottles/bottles"),
        data.join("lutris/runners/wine"),
        loc.home().join("Applications"),
    ] {
        if on_drive(&place) {
            children(&place, false, stop, &mut folders);
        }
    }
    for found in [&mut games, &mut folders] {
        found.retain(|(_, path)| on_drive(path) && trusted(path));
    }
    separate(games, folders)
}

/// Every game that Steam has a manifest for, and the folders beside them. No
/// folder on this list is inside another one, where it would count twice.
fn separate(games: Vec<Installed>, folders: Vec<Installed>) -> Vec<Installed> {
    let inside = |a: &Path, b: &Path| a != b && a.starts_with(b);
    // A folder with such games in it is a library, and no program.
    let library = |folder: &Path| games.iter().any(|(_, game)| inside(game, folder));
    let folders: Vec<_> = folders
        .into_iter()
        .filter(|(_, folder)| !library(folder))
        .collect();
    // The name from a game's manifest comes before that of its folder.
    let mut seen = HashSet::new();
    let mut all: Vec<_> = games.into_iter().chain(folders).collect();
    all.retain(|(_, folder)| seen.insert(folder.clone()));
    all.iter()
        .filter(|(_, folder)| !all.iter().any(|(_, other)| inside(folder, other)))
        .cloned()
        .collect()
}

/// Add the folders of programs in `base`. At the top of a drive and in the
/// home folder, only the folders where launchers keep their games count.
fn children(base: &Path, top: bool, stop: &AtomicBool, found: &mut Vec<Installed>) {
    if cancelled(stop) || !trusted(base) {
        return;
    }
    for (name, path) in folders_in(base) {
        if known(&name, &GAME_FOLDERS) {
            games_in(&path, found);
        } else if !top && !name.starts_with('.') {
            found.push((name, path));
        }
    }
}

/// Add the games in a folder of games. It can have those of launchers in it.
fn games_in(base: &Path, found: &mut Vec<Installed>) {
    for (name, path) in folders_in(base) {
        if known(&name, &GAME_FOLDERS) {
            games_in(&path, found);
        } else if !name.starts_with('.') {
            found.push((name, path));
        }
    }
}

/// Where programs are and where they keep their own files. Folders that begin
/// with a dot belong to programs wherever they are, and aren't on this list.
pub(crate) fn program_places() -> Vec<PathBuf> {
    let mut places = vec![PathBuf::from("/opt"), "/usr".into(), "/var".into()];
    if let Ok(loc) = Locations::find() {
        let usual = loc.usual();
        places.extend([&usual.cache, &usual.config, &usual.data, &loc.state].map(Clone::clone));
        places.push(usual.home.join("snap"));
        places.extend(steam::roots(&loc));
    }
    places
}

#[cfg(test)]
mod tests {
    use super::{super::catalogue_fixtures::fixture, *};

    #[test]
    fn games_are_listed_one_by_one_in_whatever_folder_they_are() {
        let (fixture, _) = fixture();
        for folder in [
            "Games/Chess/Data",
            "Games/Heroic/Racing",
            "Games/Library/steamapps/common/Pinball",
            "Games/Library/steamapps/common/Unknown",
            "Games/.cache/a",
            "Editor/Games",
        ] {
            fs::create_dir_all(fixture.0.join(folder)).unwrap();
        }
        let steam = || {
            let path = fixture.0.join("Games/Library/steamapps/common/Pinball");
            vec![("Pinball Deluxe".to_owned(), path)]
        };
        let names = |top, games| {
            let mut found = Vec::new();
            children(&fixture.0, top, &AtomicBool::new(false), &mut found);
            let found = separate(games, found);
            let mut names: Vec<_> = found.into_iter().map(|(name, _)| name).collect();
            names.sort();
            names
        };
        assert_eq!(names(true, steam()), ["Chess", "Pinball Deluxe", "Racing"]);
        // Without a manifest, a library is as good as any other folder.
        assert_eq!(names(true, Vec::new()), ["Chess", "Library", "Racing"]);
        assert_eq!(
            names(false, steam()),
            ["Chess", "Editor", "Pinball Deluxe", "Racing"]
        );
    }

    #[test]
    fn a_folder_is_on_the_list_once_and_not_inside_another_one() {
        let list = |paths: &[&str]| -> Vec<Installed> {
            let name = |path: &str| path.rsplit('/').next().unwrap().to_owned();
            paths.iter().map(|path| (name(path), path.into())).collect()
        };
        let games = vec![("Manifest".to_owned(), PathBuf::from("/a/library/one"))];
        let folders = list(&[
            "/a/library",
            "/a/library/one",
            "/b/two",
            "/b/two/three",
            "/b/tw",
        ]);
        let names: Vec<_> = separate(games, folders)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["Manifest", "two", "tw"]);
    }
}
