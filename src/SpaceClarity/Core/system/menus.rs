//! The menu that a right-click opens in the file manager, and what programs
//! and people have added to it. Each file manager has its own way to leave out
//! an entry. That one is used here, so the file manager's own settings show
//! the same.
use super::{KeyFile, ask, program_at};
use crate::Core::{
    apps,
    platform::desktop::{self, Folders},
    storage::switches::{self, Taken},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// What the menu is opened on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Spot {
    Files,
    /// Only certain types of files.
    Types,
    Folders,
    /// The empty space in a folder.
    Background,
}
use Spot::{Background, Files, Types};

impl Spot {
    pub(crate) const ALL: [Self; 4] = [Self::Files, Self::Types, Self::Folders, Self::Background];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Files => "All files",
            Self::Types => "Certain file types",
            Self::Folders => "Folders",
            Self::Background => "Empty space in a folder",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Manager {
    Caja,
    Dolphin,
    /// The one of GNOME.
    Nautilus,
    Nemo,
    Thunar,
}

impl Manager {
    const ALL: [Self; 5] = [
        Self::Caja,
        Self::Dolphin,
        Self::Nautilus,
        Self::Nemo,
        Self::Thunar,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Caja => "Caja",
            Self::Dolphin => "Dolphin",
            Self::Nautilus => "GNOME Files",
            Self::Nemo => "Nemo",
            Self::Thunar => "Thunar",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Self::Caja => "caja",
            Self::Dolphin => "dolphin",
            Self::Nautilus => "nautilus",
            Self::Nemo => "nemo",
            Self::Thunar => "thunar",
        }
    }
}

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Kind {
    Action,
    Script,
    Extension,
}

impl Kind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Action => "Action",
            Self::Script => "Script",
            Self::Extension => "Extension",
        }
    }
}

/// How an entry is left out.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Switch {
    /// A line in the settings of Dolphin's menu.
    Dolphin(String),
    /// A name on a list in the settings of the desktop.
    List {
        schema: &'static str,
        key: &'static str,
        name: String,
    },
    /// A script is only shown while it may be run.
    Script(PathBuf),
    /// Python only reads files whose names end with `.py`.
    Python(PathBuf),
    /// Thunar has no switch, so its entry is kept here until it is on again.
    Thunar(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub manager: Manager,
    pub kind: Kind,
    pub switch: Switch,
    pub name: String,
    pub spots: Vec<Spot>,
    /// The types of files it is for, such as `.mp4`.
    pub types: Vec<String>,
    pub on: bool,
    /// Its program isn't there any more.
    pub missing: bool,
}

impl Entry {
    /// Whether the file manager only looks at it when it starts.
    pub(crate) fn needs_restart(&self) -> bool {
        self.kind == Kind::Extension && self.manager != Manager::Dolphin
            || self.manager == Manager::Thunar
    }
}

/// The entries in the order in which they are listed.
fn sorted(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by_cached_key(|entry| {
        let name = entry.name.to_lowercase();
        (entry.manager, name, entry.kind, entry.switch.clone())
    });
    entries
}

#[derive(Debug, Default)]
pub(crate) struct Found {
    pub entries: Vec<Entry>,
    /// Not everything could be read.
    pub partial: bool,
}

/// A name without the sign for the key that chooses it. Two of them are the
/// sign itself.
fn without_mark(name: &str, mark: char) -> String {
    let mut out = String::with_capacity(name.len());
    let mut letters = name.trim().chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == mark {
            out.extend(letters.next_if_eq(&mark));
        } else {
            out.push(letter);
        }
    }
    // Some languages add the key in brackets, such as "ここ (_A)".
    let trimmed = out.trim_end_matches('.').trim_end_matches('…');
    if let Some(start) = trimmed.rfind('(')
        && trimmed.ends_with(')')
        && trimmed[start..].chars().count() == 3
        && name.contains(&format!("({mark}"))
    {
        out.truncate(start);
    }
    out.trim()
        .trim_end_matches("...")
        .trim_end_matches('…')
        .trim()
        .to_owned()
}

/// Which endings belong to the types of files that Linux knows.
#[derive(Default)]
struct Kinds(BTreeMap<String, Vec<String>>);

impl Kinds {
    fn read() -> Self {
        let text = fs::read_to_string("/usr/share/mime/globs2").unwrap_or_default();
        Self::parse(&text)
    }

    /// Each line has a weight, a type and a name such as `*.mp4`.
    fn parse(text: &str) -> Self {
        let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let mut parts = line.splitn(3, ':').skip(1);
            let (Some(kind), Some(name)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(ending) = name
                .split(':')
                .next()
                .and_then(|name| name.strip_prefix('*'))
            else {
                continue;
            };
            if ending.starts_with('.') && !ending.contains(['*', '[', '?']) {
                all.entry(kind.to_owned())
                    .or_default()
                    .push(ending.to_owned());
            }
        }
        Self(all)
    }

    /// The endings for a type such as `video/mp4` or `video/*`.
    fn of(&self, kind: &str) -> Vec<String> {
        if let Some(all) = kind.strip_suffix('*') {
            let found = self.0.iter().filter(|(name, _)| name.starts_with(all));
            return found.flat_map(|(_, endings)| endings.clone()).collect();
        }
        self.0.get(kind).cloned().unwrap_or_default()
    }

    /// Where an entry for these types is shown.
    fn spots<'a>(&self, kinds: impl Iterator<Item = &'a str>) -> (Vec<Spot>, Vec<String>) {
        let (mut spots, mut types) = (BTreeSet::new(), BTreeSet::new());
        for kind in kinds.map(str::trim).filter(|kind| !kind.is_empty()) {
            match kind {
                "all/all" | "all/" | "*" | "*/*" => spots.extend([Files, Spot::Folders]),
                "all/allfiles" | "application/octet-stream" => {
                    spots.insert(Files);
                }
                "inode/directory" | "inode/*" => {
                    spots.insert(Spot::Folders);
                }
                kind if kind.starts_with("inode/") => (),
                kind => {
                    spots.insert(Types);
                    types.extend(self.of(kind));
                }
            }
        }
        if spots.contains(&Files) {
            spots.remove(&Types);
            types.clear();
        }
        (spots.into_iter().collect(), types.into_iter().collect())
    }
}

/// Where programs put files for the desktop, the account's own folder first.
fn data_folders(folders: &Folders) -> Vec<PathBuf> {
    let common = env::var("XDG_DATA_DIRS").unwrap_or_default();
    let common = match common.as_str() {
        "" => "/usr/local/share:/usr/share",
        set => set,
    };
    let mut all = vec![folders.data.clone()];
    for folder in common.split(':').filter(|folder| folder.starts_with('/')) {
        let folder = PathBuf::from(folder.trim_end_matches('/'));
        if !all.contains(&folder) {
            all.push(folder);
        }
    }
    all
}

/// The files in these folders with this ending, sorted by name. The first one
/// with a name counts.
fn files_in(folders: &[PathBuf], ending: &str) -> Vec<(String, PathBuf)> {
    let mut all = BTreeMap::new();
    for folder in folders {
        for entry in fs::read_dir(folder).ok().into_iter().flatten().flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && name.ends_with(ending)
            {
                all.entry(name).or_insert_with(|| entry.path());
            }
        }
    }
    all.into_iter().collect()
}

/// What is the same for every file manager.
struct Reader {
    folders: Folders,
    data: Vec<PathBuf>,
    languages: Vec<String>,
    kinds: Kinds,
    /// Each list of names in the settings is only asked for once.
    lists: HashMap<(&'static str, &'static str), Option<Vec<String>>>,
    found: Found,
}

const MENU: &str = "kservicemenurc";
const SHOW: &str = "Show";

/// What KDE's own programs add by themselves, by the names of their files.
const PLUGINS: [(&str, &str, &[Spot]); 11] = [
    (
        "compressfileitemaction",
        "Compress (Ark)",
        &[Files, Spot::Folders],
    ),
    ("extractfileitemaction", "Extract (Ark)", &[Types]),
    (
        "forgetfileitemactionplugin",
        "Forget File Activity",
        &[Files, Spot::Folders],
    ),
    (
        "kactivitymanagerd_fileitem_linking_plugin",
        "Activities",
        &[Files, Spot::Folders],
    ),
    (
        "kdeconnectfileitemaction",
        "Send to a Device (KDE Connect)",
        &[Files],
    ),
    (
        "konsolefileitemaction",
        "Open a Terminal Here (Konsole)",
        &[Spot::Folders, Background],
    ),
    (
        "movetonewfolderitemaction",
        "Move to a New Folder",
        &[Files, Spot::Folders],
    ),
    (
        "setfoldericonitemaction",
        "Set the Folder Icon",
        &[Spot::Folders],
    ),
    ("sharefileitemaction", "Share", &[Files]),
    ("tagsfileitemaction", "Tags", &[Files, Spot::Folders]),
    ("wallpaperfileitemaction", "Set as Wallpaper", &[Types]),
];

impl Reader {
    fn new(folders: Folders) -> Self {
        Self {
            data: data_folders(&folders),
            folders,
            languages: apps::languages(),
            kinds: Kinds::read(),
            lists: HashMap::new(),
            found: Found::default(),
        }
    }

    fn add(&mut self, entry: Entry) {
        self.found.entries.push(entry);
    }

    fn inside(&self, place: &str) -> Vec<PathBuf> {
        self.data.iter().map(|folder| folder.join(place)).collect()
    }

    /// The names that are off. Without an answer, nobody knows.
    fn off(&mut self, schema: &'static str, key: &'static str) -> Option<Vec<String>> {
        let known = self.lists.entry((schema, key));
        let list = known.or_insert_with(|| {
            let text = ask("gsettings", &["get", schema, key]).ok()?;
            strings(&text)
        });
        self.found.partial |= list.is_none();
        list.clone()
    }

    fn dolphin(&mut self) {
        let settings = KeyFile::read(&self.folders.config.join(MENU)).unwrap_or_default();
        let on = |name: &str| !settings.is(SHOW, name, false);
        let places = [
            self.inside("kio/servicemenus"),
            self.inside("kservices5/ServiceMenus"),
        ]
        .concat();
        let mut entries = Vec::new();
        for (_, path) in files_in(&places, ".desktop") {
            match KeyFile::read(&path) {
                Ok(file) => entries.extend(service_menu(&file, &self.kinds, &self.languages, &on)),
                Err(_) => self.found.partial = true,
            }
        }
        for name in plugins() {
            let known = PLUGINS.iter().find(|(own, ..)| *own == name);
            // Dolphin's own way to hide a file, which is off unless it is asked for.
            if name == "hidefileitemaction" {
                continue;
            }
            let (title, spots) = known.map_or((name.as_str(), &[][..]), |(_, title, spots)| {
                (*title, *spots)
            });
            entries.push(Entry {
                manager: Manager::Dolphin,
                kind: Kind::Extension,
                name: title.to_owned(),
                spots: spots.to_vec(),
                types: Vec::new(),
                on: on(&name),
                missing: false,
                switch: Switch::Dolphin(name),
            });
        }
        self.found.entries.extend(entries);
    }

    fn nemo(&mut self) {
        const SCHEMA: &str = "org.nemo.plugins";
        let list = |key, name: &str| Switch::List {
            schema: SCHEMA,
            key,
            name: name.to_owned(),
        };
        if let Some(off) = self.off(SCHEMA, "disabled-actions") {
            for (name, path) in files_in(&self.inside("nemo/actions"), ".nemo_action") {
                let Ok(file) = KeyFile::read(&path) else {
                    self.found.partial = true;
                    continue;
                };
                let on = !off.contains(&name);
                let switch = list("disabled-actions", &name);
                if let Some(entry) = nemo_action(&file, &self.kinds, &self.languages, switch, on) {
                    self.add(entry);
                }
            }
        }
        if let Some(off) = self.off(SCHEMA, "disabled-scripts") {
            for path in scripts(&self.folders.data.join("nemo/scripts")) {
                let name = name_of(&path);
                if runs(&path) {
                    let switch = list("disabled-scripts", &name);
                    let on = !off.contains(&name);
                    self.add(script(Manager::Nemo, &name, switch, on));
                }
            }
        }
        let lister = [
            "/usr/libexec",
            "/usr/lib/nemo",
            "/usr/lib/x86_64-linux-gnu/nemo",
        ]
        .iter()
        .map(|place| Path::new(place).join("nemo-extensions-list"))
        .find(|path| path.is_file());
        if let Some(lister) = lister
            && let Some(off) = self.off(SCHEMA, "disabled-extensions")
        {
            let text = ask(&lister.to_string_lossy(), &[]).unwrap_or_default();
            for (id, title) in nemo_extensions(&text) {
                let on = !off.contains(&id);
                let switch = list("disabled-extensions", &id);
                self.add(extension(Manager::Nemo, &title, switch, on));
            }
        }
    }

    fn caja(&mut self) {
        const SCHEMA: &str = "org.mate.caja.extensions";
        const KEY: &str = "disabled-extensions";
        for path in scripts(&self.folders.config.join("caja/scripts")) {
            let on = runs(&path);
            self.add(script(
                Manager::Caja,
                &name_of(&path),
                Switch::Script(path),
                on,
            ));
        }
        let Some(off) = self.off(SCHEMA, KEY) else {
            return;
        };
        let mut all = Vec::new();
        for (file, path) in files_in(&self.inside("caja/extensions"), ".caja-extension") {
            let id = file.trim_end_matches(".caja-extension").to_owned();
            let about = KeyFile::read(&path).unwrap_or_default();
            let title = about.local("Caja Extension", "Name", &self.languages);
            all.push((title.unwrap_or(&id).to_owned(), id));
        }
        for (file, _) in files_in(&self.inside("caja-python/extensions"), ".py") {
            let id = file.trim_end_matches(".py").to_owned();
            all.push((id.clone(), id));
        }
        for (title, id) in all {
            let on = !off.iter().any(|name| name.eq_ignore_ascii_case(&id));
            let switch = Switch::List {
                schema: SCHEMA,
                key: KEY,
                name: id,
            };
            self.add(extension(Manager::Caja, &title, switch, on));
        }
    }

    fn nautilus(&mut self) {
        for path in scripts(&self.folders.data.join("nautilus/scripts")) {
            let on = runs(&path);
            let name = name_of(&path);
            self.add(script(Manager::Nautilus, &name, Switch::Script(path), on));
        }
        // Only the account's own extensions can be turned off without
        // changing them for everyone.
        let own = [self.folders.data.join("nautilus-python/extensions")];
        for (ending, on) in [(".py", true), (".py.off", false)] {
            for (name, path) in files_in(&own, ending) {
                let title = name.trim_end_matches(ending).to_owned();
                let switch = Switch::Python(path.with_file_name(format!("{title}.py")));
                self.add(extension(Manager::Nautilus, &title, switch, on));
            }
        }
    }

    fn thunar(&mut self) {
        let text = thunar_file(&self.folders).and_then(|path| fs::read_to_string(path).ok());
        let text = text.unwrap_or_default();
        let on = actions(&text).map(|action| (action.to_owned(), true));
        let mut all: Vec<_> = on.collect();
        match switches::load() {
            Ok(off) => all.extend(off.actions.into_iter().map(|taken| (taken.text, false))),
            Err(_) => self.found.partial = true,
        }
        for (action, on) in all {
            if let Some(entry) = thunar_action(&action, &self.kinds, &self.languages, on) {
                self.add(entry);
            }
        }
    }
}

/// The names in a list such as `['a', 'b']`.
fn strings(text: &str) -> Option<Vec<String>> {
    let text = text.trim().trim_start_matches("@as").trim();
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    let mut all = Vec::new();
    let mut letters = inner.chars();
    while let Some(letter) = letters.next() {
        if !matches!(letter, '\'' | '"') {
            continue;
        }
        let mut word = String::new();
        loop {
            match letters.next()? {
                '\\' => word.push(letters.next()?),
                end if end == letter => break,
                other => word.push(other),
            }
        }
        all.push(word);
    }
    Some(all)
}

/// The same the other way round.
fn list(names: &[String]) -> String {
    if names.is_empty() {
        return "@as []".to_owned();
    }
    let quoted = names.iter().map(|name| {
        let name = name.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{name}'")
    });
    format!("[{}]", quoted.collect::<Vec<_>>().join(", "))
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn runs(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

/// Scripts can be in folders of their own.
fn scripts(folder: &Path) -> Vec<PathBuf> {
    const DEEP: usize = 3;
    fn add(folder: &Path, depth: usize, all: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).ok().into_iter().flatten().flatten() {
            let path = entry.path();
            if name_of(&path).starts_with('.') {
                continue;
            }
            match fs::metadata(&path) {
                Ok(meta) if meta.is_dir() && depth < DEEP => add(&path, depth + 1, all),
                Ok(meta) if meta.is_file() => all.push(path),
                _ => (),
            }
        }
    }
    let mut all = Vec::new();
    add(folder, 0, &mut all);
    all.sort();
    all
}

fn script(manager: Manager, name: &str, switch: Switch, on: bool) -> Entry {
    Entry {
        manager,
        kind: Kind::Script,
        switch,
        name: name.to_owned(),
        spots: vec![Files, Spot::Folders],
        types: Vec::new(),
        on,
        missing: false,
    }
}

fn extension(manager: Manager, name: &str, switch: Switch, on: bool) -> Entry {
    Entry {
        kind: Kind::Extension,
        // Where it adds something is up to the extension.
        spots: Vec::new(),
        ..script(manager, name, switch, on)
    }
}

/// The names of the plugins for Dolphin's menu.
fn plugins() -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for lib in ["/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/usr/lib"] {
        for place in [
            "qt6/plugins/kf6/kfileitemaction",
            "qt5/plugins/kf5/kfileitemaction",
            "qt/plugins/kf5/kfileitemaction",
        ] {
            let list = fs::read_dir(Path::new(lib).join(place)).ok();
            for entry in list.into_iter().flatten().flatten() {
                let name = entry.file_name().into_string().unwrap_or_default();
                all.extend(name.strip_suffix(".so").map(str::to_owned));
            }
        }
    }
    all
}

fn service_menu(
    file: &KeyFile,
    kinds: &Kinds,
    languages: &[String],
    on: &dyn Fn(&str) -> bool,
) -> Vec<Entry> {
    const MAIN: &str = "Desktop Entry";
    if file.is(MAIN, "Hidden", true) || file.is(MAIN, "NoDisplay", true) {
        return Vec::new();
    }
    let list = |key: &str| {
        let list = file.get(MAIN, key).unwrap_or_default();
        let list = list.split([';', ',']).map(str::trim);
        let list = list.filter(|kind| kind.contains('/') && *kind != "KonqPopupMenu/Plugin");
        list.collect::<Vec<_>>()
    };
    let mut types = list("MimeType");
    if types.is_empty() {
        types = list("ServiceTypes");
    }
    if types.is_empty() {
        // Dolphin doesn't show it then.
        return Vec::new();
    }
    let (spots, types) = kinds.spots(types.into_iter());
    let above = file.local(MAIN, "X-KDE-Submenu", languages);
    let names = file.get(MAIN, "Actions").unwrap_or_default();
    let names = names.split([';', ',']).map(str::trim);
    names
        .filter(|name| !name.is_empty() && !name.starts_with("_SEPARATOR"))
        .filter_map(|name| {
            let group = format!("Desktop Action {name}");
            if file.is(&group, "NoDisplay", true) {
                return None;
            }
            let title = without_mark(file.local(&group, "Name", languages)?, '&');
            let program = file.get(&group, "Exec").map(apps::program_of);
            Some(Entry {
                manager: Manager::Dolphin,
                kind: Kind::Action,
                switch: Switch::Dolphin(name.to_owned()),
                name: above.map_or(title.clone(), |above| format!("{above}: {title}")),
                spots: spots.clone(),
                types: types.clone(),
                on: on(name),
                missing: program.is_some_and(|program| program_at(&program).is_none()),
            })
        })
        .collect()
}

fn nemo_action(
    file: &KeyFile,
    kinds: &Kinds,
    languages: &[String],
    switch: Switch,
    on: bool,
) -> Option<Entry> {
    const MAIN: &str = "Nemo Action";
    let list = |key: &str| {
        let list = file.get(MAIN, key).unwrap_or_default();
        let list = list.split(';').map(str::trim);
        list.filter(|one| !one.is_empty()).collect::<Vec<_>>()
    };
    let needed = list("Dependencies");
    if file.is(MAIN, "Active", false)
        // Nemo doesn't show it then either.
        || needed.iter().any(|name| program_at(name.trim_start_matches('!')).is_none())
        || list("Conditions").contains(&"desktop")
    {
        return None;
    }
    let title = without_mark(file.local(MAIN, "Name", languages)?, '_');
    let selection = file
        .get(MAIN, "Selection")
        .unwrap_or_default()
        .to_lowercase();
    let (mut spots, mut types) = kinds.spots(list("Mimetypes").into_iter());
    for ending in list("Extensions") {
        match ending.to_lowercase().as_str() {
            "any" => spots.extend([Files, Spot::Folders]),
            "dir" => spots.push(Spot::Folders),
            "none" | "nodirs" => spots.push(Files),
            ending => {
                spots.push(Types);
                types.push(format!(".{}", ending.trim_start_matches('.')));
            }
        }
    }
    if selection == "none" {
        (spots, types) = (vec![Background], Vec::new());
    } else if selection == "any" {
        spots.push(Background);
    }
    spots.sort();
    spots.dedup();
    let program = file
        .get(MAIN, "Exec")
        .map(apps::program_of)
        .unwrap_or_default();
    // A program in angle brackets is beside the file.
    let missing = !program.starts_with('<') && program_at(&program).is_none();
    Some(Entry {
        manager: Manager::Nemo,
        kind: Kind::Action,
        switch,
        name: title,
        spots,
        types,
        on,
        missing,
    })
}

/// The type and the name of each extension, from Nemo's own list.
fn nemo_extensions(text: &str) -> Vec<(String, String)> {
    let rows = text.lines().filter_map(|line| {
        let mut parts = line.strip_prefix("NEMO_EXTENSION:::")?.split(":::");
        let id = parts.next()?.trim().to_owned();
        let title = parts.next().unwrap_or(&id).trim().to_owned();
        Some((id, title))
    });
    let mut all: Vec<_> = rows.collect();
    all.sort();
    all.dedup();
    all
}

/// Thunar's file, or the one that it starts with.
fn thunar_file(folders: &Folders) -> Option<PathBuf> {
    [
        folders.config.join("Thunar/uca.xml"),
        "/etc/xdg/Thunar/uca.xml".into(),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

/// The actions in Thunar's file, with everything that they have.
fn actions(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = without_comments(text);
    std::iter::from_fn(move || {
        let (start, _) = rest.match_indices("<action>").next()?;
        let end = start + rest[start..].find(END)? + END.len();
        let action = &rest[start..end];
        rest = &rest[end..];
        Some(action)
    })
}

const END: &str = "</action>";

/// The part after the introduction, which can have an example in it.
fn without_comments(text: &str) -> &str {
    text.find("<actions>").map_or("", |start| &text[start..])
}

/// A text in an action. Several languages can have one.
fn tag(action: &str, name: &str, languages: &[String]) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for (start, _) in action.match_indices(&format!("<{name}")) {
        let rest = &action[start + 1 + name.len()..];
        let Some((head, body)) = rest.split_once('>') else {
            continue;
        };
        if head.ends_with('/') || !(head.is_empty() || head.starts_with(' ')) {
            continue;
        }
        let language = head
            .split_once("xml:lang=")
            .map(|(_, rest)| rest.trim_matches('"'));
        let place = match language {
            None => languages.len(),
            Some(language) => match languages.iter().position(|own| own == language) {
                Some(place) => place,
                None => continue,
            },
        };
        let text = body.split("</").next().unwrap_or_default();
        if best.is_none_or(|(before, _)| place < before) {
            best = Some((place, text));
        }
    }
    let text = best?.1.trim();
    let text = text.replace("&lt;", "<").replace("&gt;", ">");
    let text = text.replace("&quot;", "\"").replace("&apos;", "'");
    Some(text.replace("&#39;", "'").replace("&amp;", "&"))
}

/// Older files have no number for an action, and the command says which it is.
fn thunar_id(action: &str) -> Option<String> {
    let text = |name| tag(action, name, &[]).filter(|text| !text.is_empty());
    text("unique-id").or_else(|| text("command"))
}

fn thunar_action(action: &str, kinds: &Kinds, languages: &[String], on: bool) -> Option<Entry> {
    let has = |name: &str| action.contains(&format!("<{name}/>"));
    let files = ["audio", "image", "other", "text", "video"];
    let own: Vec<_> = files
        .into_iter()
        .filter(|kind| has(&format!("{kind}-files")))
        .collect();
    let patterns = tag(action, "patterns", &[]).unwrap_or_default();
    let patterns: Vec<_> = patterns
        .split(';')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    let every = patterns.is_empty() || patterns.contains(&"*");
    let (mut spots, mut types) = (Vec::new(), Vec::new());
    if own.len() == files.len() && every {
        spots.push(Files);
    } else if !own.is_empty() {
        spots.push(Types);
        if every {
            for kind in &own {
                types.extend(kinds.of(&format!("{kind}/*")));
            }
        } else {
            let endings = patterns.iter().filter_map(|name| name.strip_prefix('*'));
            types.extend(endings.map(str::to_owned));
        }
    }
    if has("directories") {
        // They are in the menu of the folder itself as well.
        spots.extend([Spot::Folders, Background]);
    }
    types.sort();
    types.dedup();
    let program = tag(action, "command", &[]).map(|command| apps::program_of(&command));
    Some(Entry {
        manager: Manager::Thunar,
        kind: Kind::Action,
        switch: Switch::Thunar(thunar_id(action)?),
        name: without_mark(&tag(action, "name", languages)?, '_'),
        spots,
        types,
        on,
        missing: program.is_some_and(|program| program_at(&program).is_none()),
    })
}

/// Take an action out of Thunar's file. The rest of the file stays as it is.
fn take_out(text: &str, id: &str) -> Option<(String, String)> {
    let found = actions(text).find(|action| thunar_id(action).as_deref() == Some(id))?;
    let start = found.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + found.len();
    let mut rest = String::with_capacity(text.len());
    rest.push_str(text[..start].trim_end_matches([' ', '\t']));
    rest.push_str(text[end..].trim_start_matches(['\n', '\r']));
    Some((found.to_owned(), rest))
}

/// Put an action back at the end.
fn put_back(text: &str, action: &str) -> String {
    match text.rfind("</actions>") {
        Some(end) => format!("{}{action}\n{}", &text[..end], &text[end..]),
        None => {
            let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
            format!("{head}<actions>\n{action}\n</actions>\n")
        }
    }
}

fn turn_thunar(folders: &Folders, id: &str, on: bool) -> io::Result<()> {
    let own = folders.config.join("Thunar/uca.xml");
    let text = match thunar_file(folders) {
        Some(path) => fs::read_to_string(path)?,
        None => String::new(),
    };
    let gone = || io::Error::from(io::ErrorKind::NotFound);
    if on {
        let off = switches::load()?.actions;
        let action = off
            .into_iter()
            .find(|taken| taken.id == id)
            .ok_or_else(gone)?;
        // It may have been added again in Thunar.
        if take_out(&text, id).is_none() {
            super::keyfile::write(&own, put_back(&text, &action.text).as_bytes())?;
        }
        return switches::change(|all| all.actions.retain(|taken| taken.id != id));
    }
    let (action, rest) = take_out(&text, id).ok_or_else(gone)?;
    // It is kept before it is taken out, so that it can't get lost.
    switches::change(|all| {
        all.actions.retain(|taken| taken.id != id);
        all.actions.push(Taken {
            id: id.to_owned(),
            text: action,
        });
    })?;
    super::keyfile::write(&own, rest.as_bytes())
}

pub(crate) fn load() -> Found {
    let Ok(folders) = Folders::find() else {
        return Found {
            partial: true,
            ..Default::default()
        };
    };
    let mut reader = Reader::new(folders);
    for manager in Manager::ALL {
        if desktop::find_program(manager.program()).is_none() {
            continue;
        }
        match manager {
            Manager::Caja => reader.caja(),
            Manager::Dolphin => reader.dolphin(),
            Manager::Nautilus => reader.nautilus(),
            Manager::Nemo => reader.nemo(),
            Manager::Thunar => reader.thunar(),
        }
    }
    let mut found = reader.found;
    found.entries = sorted(found.entries);
    found
}

pub(crate) fn turn(entry: &Entry, on: bool) -> io::Result<()> {
    let folders = Folders::find()?;
    match &entry.switch {
        Switch::Dolphin(name) => {
            let path = folders.config.join(MENU);
            let mut settings = match KeyFile::read(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => KeyFile::default(),
                result => result?,
            };
            settings.set(SHOW, name, (!on).then_some("false"));
            settings.write(&path)
        }
        Switch::List { schema, key, name } => {
            let text = ask("gsettings", &["get", schema, key])?;
            let mut names = strings(&text).ok_or(io::ErrorKind::InvalidData)?;
            names.retain(|other| !other.eq_ignore_ascii_case(name));
            if !on {
                names.push(name.clone());
            }
            ask("gsettings", &["set", schema, key, &list(&names)]).map(drop)
        }
        Switch::Script(path) => {
            let mut allowed = fs::metadata(path)?.permissions();
            let mode = allowed.mode();
            // Whoever may read it may run it.
            let run = (mode & 0o444) >> 2;
            allowed.set_mode(if on { mode | run } else { mode & !0o111 });
            fs::set_permissions(path, allowed)
        }
        Switch::Python(path) => {
            let off = path.with_extension("py.off");
            let (from, to) = if on { (&off, path) } else { (path, &off) };
            if to.exists() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(from, to)
        }
        Switch::Thunar(id) => turn_thunar(&folders, id, on),
    }
}

/// Close the windows of file managers, so that they read everything again. The
/// next window starts them.
pub(crate) fn restart(managers: &BTreeSet<Manager>) -> io::Result<()> {
    for manager in managers {
        let name = manager.program();
        let running = crate::Core::platform::processes::running();
        if running.iter().any(|process| process.name == name) {
            ask(name, &["-q"])?;
        }
    }
    Ok(())
}

/// Entries for the demo, on a computer that doesn't exist.
pub(crate) fn demo() -> Found {
    let entry = |manager, kind, name: &str, spots: &[Spot], types: &[&str], on| Entry {
        manager,
        kind,
        switch: Switch::Dolphin(name.to_owned()),
        name: name.into(),
        spots: spots.to_vec(),
        types: types.iter().map(|&kind| kind.into()).collect(),
        on,
        missing: name == "Scan with Old Scanner",
    };
    use Kind::{Action, Extension, Script};
    use Manager::{Dolphin, Thunar};
    let radio = [
        ".aac", ".aiff", ".flac", ".m4a", ".mp3", ".ogg", ".opus", ".wav", ".wma",
    ];
    let folders = Spot::Folders;
    let entries = vec![
        entry(
            Dolphin,
            Extension,
            "Compress (Ark)",
            &[Files, folders],
            &[],
            true,
        ),
        entry(
            Dolphin,
            Extension,
            "Extract (Ark)",
            &[Types],
            &[".7z", ".tar.gz", ".zip"],
            true,
        ),
        entry(
            Dolphin,
            Extension,
            "Open a Terminal Here (Konsole)",
            &[folders, Background],
            &[],
            true,
        ),
        entry(
            Dolphin,
            Extension,
            "Send to a Device (KDE Connect)",
            &[Files],
            &[],
            false,
        ),
        entry(
            Dolphin,
            Action,
            "Cloud Drive: Share a Link",
            &[Files, folders],
            &[],
            false,
        ),
        entry(
            Dolphin,
            Action,
            "Edit with Studio Canvas",
            &[Types],
            &[".bmp", ".jpg", ".png"],
            true,
        ),
        entry(
            Dolphin,
            Action,
            "Open with Code Bench",
            &[Files, folders],
            &[],
            true,
        ),
        entry(
            Dolphin,
            Action,
            "Play with Pocket Radio",
            &[Types],
            &radio,
            true,
        ),
        entry(
            Dolphin,
            Action,
            "Scan with Old Scanner",
            &[Files, folders],
            &[],
            true,
        ),
        entry(
            Thunar,
            Action,
            "Open Terminal Here",
            &[folders, Background],
            &[],
            true,
        ),
        entry(
            Thunar,
            Action,
            "Resize Pictures",
            &[Types],
            &[".jpg", ".png", ".webp"],
            false,
        ),
        entry(
            Manager::Nautilus,
            Script,
            "Copy Path",
            &[Files, folders],
            &[],
            true,
        ),
    ];
    Found {
        entries: sorted(entries),
        partial: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Kinds {
        Kinds::parse(
            "# This file\n50:video/mp4:*.mp4\n50:video/mp4:*.m4v\n50:video/webm:*.webm:cs\n\
             50:text/x-makefile:makefile\n50:image/png:*.png\n50:image/jpeg:*.jpg\n",
        )
    }

    #[test]
    fn names_lose_the_sign_for_their_key() {
        for (name, mark, shown) in [
            ("Open with &Code", '&', "Open with Code"),
            ("Drag && Drop", '&', "Drag & Drop"),
            (
                "Create a new l_auncher here...",
                '_',
                "Create a new launcher here",
            ),
            ("ここに作成 (_A)...", '_', "ここに作成"),
            ("Open (x)", '_', "Open (x)"),
            ("a__b", '_', "a_b"),
            ("", '_', ""),
        ] {
            assert_eq!(without_mark(name, mark), shown);
        }
    }

    #[test]
    fn types_of_files_are_shown_by_their_endings() {
        let kinds = kinds();
        let spots = |list: &[&str]| kinds.spots(list.iter().copied());
        assert_eq!(
            spots(&["video/*"]),
            (
                vec![Types],
                [".m4v", ".mp4", ".webm"].map(String::from).into()
            )
        );
        assert_eq!(
            spots(&["image/png", "inode/directory"]),
            (vec![Types, Spot::Folders], vec![".png".into()])
        );
        assert_eq!(
            spots(&["image/png", "application/octet-stream"]),
            (vec![Files], vec![])
        );
        assert_eq!(spots(&["all/all"]).0, [Files, Spot::Folders]);
    }

    #[test]
    fn dolphin_has_a_switch_for_each_action() {
        let menu = KeyFile::parse(
            "[Desktop Entry]\nType=Service\nMimeType=image/png;image/jpeg;\nActions=big;small;gone;\n\
             X-KDE-Submenu=Resize\nX-KDE-Submenu[de]=Skalieren\n\n[Desktop Action big]\n\
             Name=&Large\nExec=sh %f\n\n[Desktop Action small]\nName=Small\nName[de]=Klein\n\
             Exec=/nowhere/tool\n",
        );
        let on = |name: &str| name != "small";
        let found = service_menu(&menu, &kinds(), &["de".into()], &on);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "Skalieren: Large");
        assert_eq!(found[1].name, "Skalieren: Klein");
        assert!(found[0].on && !found[0].missing && !found[1].on && found[1].missing);
        assert_eq!(found[0].types, [".jpg", ".png"]);
        assert_eq!(found[1].switch, Switch::Dolphin("small".into()));
        let hidden = KeyFile::parse("[Desktop Entry]\nHidden=true\nActions=a;\n");
        assert!(service_menu(&hidden, &kinds(), &[], &on).is_empty());
        // Dolphin needs to know for which files an entry is. KDE itself comes
        // with one that says it in a way that Dolphin doesn't read any more.
        for (key, shown) in [
            ("ServiceTypes=KonqPopupMenu/Plugin,font/ttf", 1),
            ("X-KDE-ServiceTypes=KonqPopupMenu/Plugin,font/ttf", 0),
            ("ServiceTypes=KonqPopupMenu/Plugin", 0),
        ] {
            let text = format!(
                "[Desktop Entry]\nType=Service\n{key}\nActions=a\n\
                 [Desktop Action a]\nName=Install...\n"
            );
            let menu = KeyFile::parse(&text);
            let found = service_menu(&menu, &kinds(), &[], &on);
            assert_eq!(found.len(), shown, "{key}");
        }
    }

    #[test]
    fn nemo_only_lists_what_it_can_show() {
        let read = |text: &str| {
            let file = KeyFile::parse(&format!("[Nemo Action]\nName=_Mount\n{text}"));
            nemo_action(&file, &kinds(), &[], Switch::Dolphin("x".into()), true)
        };
        let entry = read("Exec=sh -c %F\nSelection=s\nExtensions=iso;.img;\n").unwrap();
        assert_eq!((entry.name.as_str(), entry.missing), ("Mount", false));
        assert_eq!(entry.types, [".iso", ".img"]);
        assert_eq!(entry.spots, [Types]);
        let entry = read("Exec=<a/b.py>\nSelection=any\nExtensions=any;\n").unwrap();
        assert_eq!(entry.spots, [Files, Spot::Folders, Background]);
        assert!(!entry.missing);
        let entry = read("Exec=x\nSelection=None\nExtensions=any;\n").unwrap();
        assert_eq!(entry.spots, [Background]);
        for text in [
            "Exec=sh\nActive=false\n",
            "Exec=sh\nDependencies=no-such-program-here;\n",
            "Exec=sh\nConditions=desktop;\n",
        ] {
            assert!(read(text).is_none(), "{text}");
        }
        assert_eq!(
            nemo_extensions(
                "x\nNEMO_EXTENSION:::NemoShare:::Nemo Share:::Shares\nNEMO_EXTENSION:::B\n"
            ),
            [
                ("B".into(), "B".into()),
                ("NemoShare".into(), "Nemo Share".into())
            ]
        );
    }

    #[test]
    fn lists_in_the_settings_are_read_and_written() {
        assert_eq!(strings("@as []\n").unwrap(), [""; 0]);
        let names = ["a.nemo_action".to_owned(), r"it's \ here".to_owned()];
        assert_eq!(
            strings(r"['a.nemo_action', 'it\'s \\ here']").unwrap(),
            names
        );
        assert_eq!(strings(r#"["it's"]"#).unwrap(), ["it's"]);
        assert_eq!(strings(&list(&names)).unwrap(), names);
        assert_eq!(strings(&list(&[])).unwrap().len(), 0);
        assert!(strings("nothing").is_none() && strings("['a").is_none());
    }

    const THUNAR: &str = "<?xml version=\"1.0\"?>\n<!-- <action> in an example </action> -->\n\
        <actions>\n<action>\n\t<icon>t</icon>\n\t<name>Open Terminal Here</name>\n\
        \t<name xml:lang=\"de\">Terminal &amp; mehr</name>\n\t<unique-id>1600-1</unique-id>\n\
        \t<command>sh --dir %f</command>\n\t<patterns>*</patterns>\n\t<startup-notify/>\n\
        \t<directories/>\n</action>\n<action>\n\t<name>Shrink</name>\n\t<command>/nowhere/x %F</command>\n\
        \t<patterns>*.jpg;*.png</patterns>\n\t<image-files/>\n</action>\n</actions>\n";

    #[test]
    fn thunar_has_all_its_actions_in_one_file() {
        let all: Vec<_> = actions(THUNAR).collect();
        assert_eq!(all.len(), 2);
        let first = thunar_action(all[0], &kinds(), &["de".into()], true).unwrap();
        assert_eq!(first.name, "Terminal & mehr");
        assert_eq!(first.switch, Switch::Thunar("1600-1".into()));
        assert_eq!(first.spots, [Spot::Folders, Background]);
        assert!(!first.missing);
        let second = thunar_action(all[1], &kinds(), &[], false).unwrap();
        assert_eq!(second.switch, Switch::Thunar("/nowhere/x %F".into()));
        assert_eq!(second.types, [".jpg", ".png"]);
        assert!(second.missing && !second.on);
    }

    #[test]
    fn an_action_of_thunar_comes_back_as_it_was() {
        let (action, rest) = take_out(THUNAR, "1600-1").unwrap();
        assert!(action.starts_with("<action>") && action.ends_with("</action>"));
        assert_eq!(actions(&rest).count(), 1);
        assert!(take_out(&rest, "1600-1").is_none());
        assert!(rest.starts_with("<?xml version=\"1.0\"?>\n<!-- <action> in an example"));
        let again = put_back(&rest, &action);
        assert_eq!(actions(&again).count(), 2);
        assert_eq!(take_out(&again, "1600-1").unwrap().0, action);
        assert_eq!(actions(&put_back("", &action)).count(), 1);
    }

    #[test]
    fn a_script_is_turned_off_without_the_right_to_run() {
        let folder = crate::Core::tests_folder().join(format!("sc-scripts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("More")).unwrap();
        for name in ["Resize", "More/Rotate", ".hidden"] {
            fs::write(folder.join(name), "#!/bin/sh\n").unwrap();
        }
        let found = scripts(&folder);
        assert_eq!(found, [folder.join("More/Rotate"), folder.join("Resize")]);
        let path = folder.join("Resize");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let entry = script(Manager::Caja, "Resize", Switch::Script(path.clone()), false);
        turn(&entry, true).unwrap();
        let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o750);
        assert!(runs(&path));
        turn(&entry, false).unwrap();
        assert_eq!(mode(), 0o640);
        // An extension only counts with its ending.
        let python = folder.join("own.py");
        fs::write(&python, "").unwrap();
        let entry = extension(
            Manager::Nautilus,
            "own",
            Switch::Python(python.clone()),
            true,
        );
        assert!(entry.needs_restart());
        turn(&entry, false).unwrap();
        assert!(!python.exists() && folder.join("own.py.off").exists());
        turn(&entry, true).unwrap();
        assert!(python.exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_demo_has_entries_of_every_kind() {
        let found = demo();
        assert_eq!(sorted(found.entries.clone()), found.entries);
        for spot in Spot::ALL {
            assert!(
                found
                    .entries
                    .iter()
                    .any(|entry| entry.spots.contains(&spot))
            );
        }
        for kind in [Kind::Action, Kind::Script, Kind::Extension] {
            assert!(found.entries.iter().any(|entry| entry.kind == kind));
        }
        assert!(found.entries.iter().any(|entry| !entry.on));
        assert!(found.entries.iter().any(|entry| entry.missing));
    }
}
