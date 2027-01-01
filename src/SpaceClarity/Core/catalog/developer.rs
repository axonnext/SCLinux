//! Developer caches in the account's standard locations. Do not read tool
//! settings or environment overrides to discover more deletion targets.
use super::*;
use std::{
    io::Read,
    process::{Command, Stdio},
    time::Instant,
};

/// Where package managers and compilers keep what they can get or make again.
const TOOLS: [(&str, In, &str); 34] = [
    ("npm", In::Home, ".npm/_cacache"),
    ("pip", In::Cache, "pip"),
    ("Yarn", In::Cache, "yarn"),
    ("Yarn", In::Home, ".yarn/berry/cache"),
    ("NuGet", In::Data, "NuGet/http-cache"),
    ("NuGet", In::Data, "NuGet/v3-cache"),
    ("NuGet", In::Home, ".nuget/packages"),
    ("Poetry", In::Cache, "pypoetry/artifacts"),
    ("Composer", In::Cache, "composer/files"),
    ("Composer", In::Home, ".composer/cache/files"),
    ("Go", In::Cache, "go-build"),
    ("sccache", In::Cache, "sccache"),
    ("pnpm", In::Data, "pnpm/store"),
    ("pnpm", In::Home, ".pnpm-store"),
    ("uv", In::Cache, "uv"),
    ("vcpkg", In::Cache, "vcpkg/archives"),
    ("Deno", In::Cache, "deno"),
    ("Playwright", In::Cache, "ms-playwright"),
    ("Cypress", In::Cache, "Cypress"),
    ("Puppeteer", In::Cache, "puppeteer"),
    ("Selenium", In::Cache, "selenium"),
    ("Cargo", In::Home, ".cargo/registry/cache"),
    ("rustup", In::Home, ".rustup/downloads"),
    ("Gradle", In::Home, ".gradle/caches/build-cache-1"),
    ("Maven", In::Home, ".m2/repository"),
    ("Bun", In::Home, ".bun/install/cache"),
    ("Homebrew", In::Cache, "Homebrew"),
    ("Zig", In::Cache, "zig"),
    ("Bazel", In::Cache, "bazel/_bazel_install"),
    ("Bazelisk", In::Cache, "bazelisk/downloads"),
    ("node-gyp", In::Cache, "node-gyp"),
    ("Electron", In::Cache, "electron"),
    ("electron-builder", In::Cache, "electron-builder"),
    ("pre-commit", In::Cache, "pre-commit"),
];

const DOCKER_DETAIL: &str = "Estimate only. Docker prunes dangling build cache unused for 7 days.";

/// Editors that were made with Electron, by the name of their folder for
/// settings.
const EDITORS: [(&str, &str); 6] = [
    ("Visual Studio Code", "Code"),
    ("Visual Studio Code", "Code - OSS"),
    ("Visual Studio Code Insiders", "Code - Insiders"),
    ("VSCodium", "VSCodium"),
    ("Cursor", "Cursor"),
    ("Windsurf", "Windsurf"),
];

impl Catalogue<'_> {
    pub(super) fn developer_caches(&mut self) {
        let loc = self.loc;
        for shelf in &loc.shelves {
            if cancelled(self.stop) {
                return;
            }
            // Package archives can be needed for an offline build. Preserve
            // read-only files even when the browser cache override is enabled.
            for (label, place, path) in TOOLS {
                self.developer_leaf(label, shelf.folder(place).join(path), Action::Tree);
            }
            self.ccache_buckets(&shelf.cache.join("ccache"));
            self.ccache_buckets(&shelf.home.join(".ccache"));
            for (label, name) in EDITORS {
                let editor = shelf.config.join(name);
                if !trusted(&editor) {
                    continue;
                }
                for leaf in CACHE_NAMES
                    .into_iter()
                    .chain(GRAPHICS_NAMES)
                    .chain(["CachedData"])
                {
                    self.developer_leaf(label, editor.join(leaf), Action::Cache);
                }
                self.developer_leaf(label, editor.join("CachedExtensionVSIXs"), Action::Tree);
            }
            let docker = shelf.config.join("Docker Desktop");
            if trusted(&docker) {
                for leaf in ["Code Cache", "GPUCache"].into_iter().chain(GRAPHICS_NAMES) {
                    self.developer_leaf("Docker Desktop", docker.join(leaf), Action::Cache);
                }
            }
            // LocalHistory, settings and plugins can sit next to the indexes.
            for vendor in ["JetBrains", "Google"] {
                for product in directories(&shelf.cache.join(vendor), self.stop) {
                    let Some(name) = product.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if let Some(label) = ide_label(vendor, name) {
                        for leaf in ["caches", "index"] {
                            self.developer_leaf(label, product.join(leaf), Action::Tree);
                        }
                    }
                }
            }
        }
    }

    /// What Docker kept from building images, if it can say how much that is.
    pub(super) fn docker(&mut self) {
        if cancelled(self.stop) {
            return;
        }
        if let Some((path, bytes)) = docker_measure(self.stop) {
            self.add(
                DEVELOPERS,
                "Docker",
                DOCKER_DETAIL,
                path,
                Action::DockerCache,
                false,
                0,
                bytes,
            );
        }
    }

    fn developer_leaf(&mut self, label: &str, path: PathBuf, action: Action) {
        // A redirected folder can place a cache inside another catalogue
        // entry.
        if cancelled(self.stop)
            || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            || self
                .rules
                .iter()
                .any(|r| r.action.directory() && overlap(&r.path, &path))
        {
            return;
        }
        self.add(DEVELOPERS, label, REBUILT, path, action, false, 0, 0);
    }

    fn ccache_buckets(&mut self, root: &Path) {
        // ccache.conf may live in the cache root. A populated bucket has
        // a single hexadecimal digit as its name and its own cache marker.
        for bucket in directories(root, self.stop) {
            let Some(name) = bucket.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.len() == 1 && name.as_bytes()[0].is_ascii_hexdigit() {
                let marker = bucket.join("CACHEDIR.TAG");
                if fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
                    self.developer_leaf("ccache", bucket, Action::Tree);
                }
            }
        }
    }
}

/// Match a product and a release such as IdeaIC2024.3 or AndroidStudio2025.1.2.
/// A renamed backup or an unrelated directory under the vendor is excluded.
fn ide_label(vendor: &str, name: &str) -> Option<&'static str> {
    let (product, version) = name.split_at(name.find("20")?);
    let mut parts = version.split('.');
    let year = parts.next()?;
    if year.len() != 4
        || !year.bytes().all(|b| b.is_ascii_digit())
        || !matches!(parts.next(), Some("1" | "2" | "3"))
        || parts
            .next()
            .is_some_and(|p| p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit()))
        || parts.next().is_some()
    {
        return None;
    }
    match (vendor, product) {
        ("Google", "AndroidStudio" | "AndroidStudioPreview") => Some("Android Studio"),
        ("JetBrains", "IntelliJIdea" | "IdeaIC") => Some("IntelliJ IDEA"),
        ("JetBrains", "PyCharm" | "PyCharmCE") => Some("PyCharm"),
        ("JetBrains", "WebStorm") => Some("WebStorm"),
        ("JetBrains", "PhpStorm") => Some("PhpStorm"),
        ("JetBrains", "GoLand") => Some("GoLand"),
        ("JetBrains", "Rider") => Some("Rider"),
        ("JetBrains", "CLion") => Some("CLion"),
        ("JetBrains", "RustRover") => Some("RustRover"),
        ("JetBrains", "DataGrip") => Some("DataGrip"),
        ("JetBrains", "RubyMine") => Some("RubyMine"),
        ("JetBrains", "DataSpell") => Some("DataSpell"),
        _ => None,
    }
}

/// The Maven repository may contain locally published artefacts with no
/// downloadable copy. Only consider a file explicitly recorded as remote.
fn maven_download(file: &Path, filename: &str) -> bool {
    let Some(parent) = file.parent() else {
        return false;
    };
    let record = parent.join("_remote.repositories");
    if !trusted(&record)
        || !fs::symlink_metadata(&record).is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024)
    {
        return false;
    }
    let Ok(input) = files::open(&record, libc::O_RDONLY).map(fs::File::from) else {
        return false;
    };
    if !input.metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut tracking = String::new();
    if input
        .take(64 * 1024 + 1)
        .read_to_string(&mut tracking)
        .is_err()
        || tracking.len() > 64 * 1024
    {
        return false;
    }
    let mut remote = false;
    for line in tracking.lines() {
        if let Some(id) = line
            .strip_prefix(filename)
            .and_then(|s| s.strip_prefix('>'))
        {
            let Some(id) = id.strip_suffix('=') else {
                return false;
            };
            // A local install is tracked with an empty repository identifier.
            if id.is_empty() || id.contains(['=', '>', ' ', '\t']) {
                return false;
            }
            remote = true;
        }
    }
    remote
}

fn numeric(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

fn revision(v: &str) -> bool {
    let mut parts = v.split('.');
    parts.next().is_some_and(numeric) && parts.next().is_some_and(numeric) && parts.all(numeric)
}

fn test_browser(name: &str, parts: &[&str]) -> bool {
    // Only installed testing runtimes, never real browser user profiles or
    // a test runner's cookies, history, logs, credentials or configuration.
    if parts.iter().any(|part| {
        part.starts_with('.')
            || part.to_ascii_lowercase().starts_with("profile ")
            || private_web_data(part)
            || known(
                part,
                &[
                    "Default",
                    "User Data",
                    "Profiles",
                    "History",
                    "Cookies",
                    "Login Data",
                    "Cookies-journal",
                    "History-journal",
                    "Web Data",
                    "Favicons",
                    "places.sqlite",
                    "cookies.sqlite",
                    "logins.json",
                    "Local State",
                    "Preferences",
                    "Bookmarks",
                    "Crashpad",
                ],
            )
    }) {
        return false;
    }
    match (name, parts) {
        ("Playwright", [version, _, ..]) => {
            version.rsplit_once('-').is_some_and(|(browser, rev)| {
                numeric(rev)
                    && matches!(
                        browser,
                        "chromium"
                            | "chromium_headless_shell"
                            | "chromium-headless-shell"
                            | "firefox"
                            | "webkit"
                            | "ffmpeg"
                            | "winldd"
                    )
            })
        }
        ("Cypress", [version, "Cypress", _, ..]) => revision(version),
        (
            "Puppeteer",
            [
                "chrome" | "chrome-headless-shell" | "chromium" | "firefox",
                platform,
                _,
                ..,
            ],
        ) => platform.split_once('-').is_some_and(|(os, version)| {
            os.starts_with("linux") && (revision(version) || numeric(version))
        }),
        (
            "Selenium",
            [
                "chrome" | "chromedriver" | "firefox" | "geckodriver" | "msedgedriver" | "edge",
                "linux64" | "linux-aarch64" | "linux32",
                version,
                _,
                ..,
            ],
        ) => revision(version),
        _ => false,
    }
}

pub(super) fn accepts_cache_file(rule: &Rule, file: &Path) -> bool {
    if rule.group != DEVELOPERS
        || rule.default_selected
        || !matches!(rule.action, Action::Tree | Action::Cache)
    {
        return false;
    }
    let Ok(relative) = file.strip_prefix(&rule.path) else {
        return false;
    };
    let Some(parts) = relative
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let Some(&name) = parts.last() else {
        return false;
    };
    if parts.iter().any(|p| {
        browser_profile_component(p)
            || known(
                p,
                &[
                    ".git",
                    ".env",
                    ".npmrc",
                    ".yarnrc",
                    ".netrc",
                    "settings.xml",
                    "NuGet.Config",
                    "credentials",
                ],
            )
    }) {
        return false;
    }
    match rule.label.as_str() {
        "Maven" => {
            parts.len() >= 4
                && name
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| matches!(ext, "jar" | "aar" | "war" | "ear" | "zip"))
                && maven_download(file, name)
        }
        "NuGet" if rule.path.ends_with(".nuget/packages") => {
            let [id, version, _, ..] = parts.as_slice() else {
                return false;
            };
            !id.starts_with('.')
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && revision(version.split(['-', '+']).next().unwrap_or_default())
        }
        "pnpm" => {
            matches!(parts.as_slice(), [v, "files"|"index", _, ..] if v.strip_prefix('v').is_some_and(numeric))
        }
        "Bun" => {
            (parts.len() >= 2 && parts[0].contains('@'))
                || name.ends_with(".npm")
                || name.ends_with(".tgz")
        }
        "Deno" => {
            parts.len() >= 2
                && matches!(
                    parts[0],
                    "deps" | "gen" | "npm" | "remote" | "dl" | "wasm" | "jsr"
                )
        }
        "uv" => {
            parts.len() >= 2
                && parts[0].rsplit_once("-v").is_some_and(|(prefix, v)| {
                    numeric(v)
                        && matches!(
                            prefix,
                            "archive"
                                | "wheels"
                                | "built-wheels"
                                | "sdists"
                                | "flat-index"
                                | "simple"
                                | "interpreter"
                                | "environments"
                        )
                })
        }
        "vcpkg" => name.strip_suffix(".zip").is_some_and(|hash| {
            matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit())
        }),
        "Playwright" | "Puppeteer" | "Cypress" | "Selenium" => test_browser(&rule.label, &parts),
        "ccache" => !name.eq_ignore_ascii_case("CACHEDIR.TAG"),
        _ => true,
    }
}

fn docker_bytes(output: &str) -> Option<u64> {
    let value = output.lines().find_map(|line| {
        let (kind, amount) = line.split_once('|')?;
        kind.trim()
            .eq_ignore_ascii_case("Build Cache")
            .then_some(amount.trim())
    })?;
    let cut = value.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let amount: f64 = value[..cut].parse().ok()?;
    let scale: f64 = match value[cut..].split_ascii_whitespace().next()? {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1048576.0,
        "GiB" => 1073741824.0,
        "TiB" => 1099511627776.0,
        _ => return None,
    };
    let bytes = (amount * scale).round();
    (bytes.is_finite() && bytes > 0.0 && bytes < u64::MAX as f64).then_some(bytes as u64)
}

/// Where Docker listens on this computer. Other computers are never asked,
/// whatever its settings say.
fn docker_sockets(home: &Path, runtime: Option<PathBuf>) -> Vec<PathBuf> {
    let mut all = vec![PathBuf::from("/run/docker.sock")];
    all.extend(runtime.map(|folder| folder.join("docker.sock")));
    all.push(home.join(".docker/desktop/docker.sock"));
    all.push(home.join(".docker/run/docker.sock"));
    all
}

fn docker_program() -> Option<PathBuf> {
    let places = ["/usr/bin/docker", "/usr/local/bin/docker"];
    let found = places.iter().map(|path| Path::new(path).canonicalize());
    found
        .flatten()
        // The one from Snap is only a link to Snap itself.
        .find(|path| path.ends_with("docker") && files::runs(path) && trusted(path))
}

fn docker_run(exe: &Path, prune: bool, stop: &AtomicBool) -> io::Result<String> {
    let missing = || io::Error::from(io::ErrorKind::NotFound);
    let folders = Folders::find()?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let socket = docker_sockets(&folders.home, runtime)
        .into_iter()
        .find(|path| std::os::unix::net::UnixStream::connect(path).is_ok())
        .ok_or_else(missing)?;
    if cancelled(stop) || docker_program().is_none_or(|program| program != exe) {
        return Err(missing());
    }
    // Use only this program and the local socket. Ignore credentials,
    // contexts, settings, plug-ins and remote builders. There is no shell.
    let mut command = Command::new(exe);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("DOCKER_CONFIG", "/nonexistent")
        .env("DOCKER_BUILDKIT", "0")
        .arg("--host")
        .arg(format!("unix://{}", socket.display()))
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if prune {
        // Only the separately reviewed build cache can get here. Never
        // system prune, never images or volumes.
        command
            .args(["builder", "prune", "--filter", "until=168h", "--force"])
            .stdout(Stdio::null());
    } else {
        command
            .args(["system", "df", "--format", "{{.Type}}|{{.Reclaimable}}"])
            .stdout(Stdio::piped());
    }
    let mut child = command.spawn()?;
    let output = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let read = output.map(|output| output.take(8192).read_to_string(&mut text));
        read.transpose().map(|_| text)
    });
    let start = Instant::now();
    let limit = Duration::from_secs(if prune { 60 } else { 6 });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return reader.join().map_err(|_| io::ErrorKind::Other)?;
            }
            Ok(Some(_)) => return Err(io::ErrorKind::Other.into()),
            Ok(None) if !cancelled(stop) && start.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
}

fn docker_measure(stop: &AtomicBool) -> Option<(PathBuf, u64)> {
    let exe = docker_program()?;
    let bytes = docker_bytes(&docker_run(&exe, false, stop).ok()?)?;
    Some((exe, bytes))
}

pub(crate) fn prune_docker_cache(rule: &Rule) -> io::Result<()> {
    if rule.group == DEVELOPERS
        && rule.action == Action::DockerCache
        && !rule.default_selected
        && rule.min_bytes > 0
    {
        return docker_run(&rule.path, true, &AtomicBool::new(false)).map(drop);
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core::catalog::catalogue_fixtures::{catalogue, fixture};

    fn put(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"fixture").unwrap();
    }

    #[test]
    fn standard_caches_need_review_and_preserve_package_read_only_files() {
        let (_guard, loc) = fixture();
        let usual = loc.usual();
        let mut expected: Vec<_> = TOOLS
            .iter()
            .map(|(label, place, path)| (usual.folder(*place).join(path), *label, Action::Tree))
            .collect();
        for (path, label, action) in [
            ("Code/CachedData", "Visual Studio Code", Action::Cache),
            (
                "Code - Insiders/CachedExtensionVSIXs",
                "Visual Studio Code Insiders",
                Action::Tree,
            ),
            ("VSCodium/Cache", "VSCodium", Action::Cache),
            ("Cursor/Code Cache", "Cursor", Action::Cache),
            ("Windsurf/GPUCache", "Windsurf", Action::Cache),
            ("Docker Desktop/GPUCache", "Docker Desktop", Action::Cache),
        ] {
            expected.push((usual.config.join(path), label, action));
        }
        for (path, ..) in &expected {
            fs::create_dir_all(path).unwrap();
        }
        for beside in [
            usual.home.join(".cargo/git/checkouts"),
            usual.home.join(".cargo/registry/src"),
            usual.home.join(".rustup/toolchains"),
            usual.home.join(".gradle/caches/modules-2"),
            usual.home.join(".docker/contexts"),
            usual.home.join(".npm/_logs"),
            usual.cache.join("pypoetry/virtualenvs"),
            usual.config.join("Docker Desktop/Local Storage"),
            usual.config.join("Docker Desktop/Cache"),
            usual.config.join("Code/User/workspaceStorage"),
            usual.config.join("Cursor/User/History"),
        ] {
            fs::create_dir_all(beside).unwrap();
        }
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        c.developer_caches();
        c.developer_caches();
        assert_eq!(c.rules.len(), expected.len());
        for (path, label, action) in expected {
            let rule = c.rules.iter().find(|rule| rule.path == path);
            let rule = rule.unwrap_or_else(|| panic!("{path:?}"));
            assert_eq!((rule.label.as_str(), rule.action), (label, action));
            assert_eq!(rule.group, DEVELOPERS);
            assert!(rule.requires_review());
            assert!(!rule.default_selected && !rule.auto_selectable() && !rule.weekly());
        }
    }

    #[test]
    fn ide_folders_need_a_known_product_and_release_and_ccache_needs_a_marker() {
        let (_guard, loc) = fixture();
        let usual = loc.usual();
        let expected = [
            usual.cache.join("JetBrains/IdeaIC2024.3/caches"),
            usual.cache.join("JetBrains/RustRover2026.1/index"),
            usual.cache.join("Google/AndroidStudio2025.1.2/caches"),
            usual.cache.join("ccache/f"),
            usual.home.join(".ccache/3"),
        ];
        for path in &expected {
            fs::create_dir_all(path).unwrap();
            if path.ends_with("f") || path.ends_with("3") {
                put(&path.join("CACHEDIR.TAG"));
            }
        }
        for leaf in [
            "JetBrains/IdeaIC2024.3/LocalHistory",
            "JetBrains/IdeaIC2024.3-backup/caches",
            "JetBrains/PyCharm2026.2.1.2/index",
            "JetBrains/Other2026.1/caches",
            "Google/IdeaIC2024.3/caches",
            "ccache/a",
            "ccache/other",
        ] {
            fs::create_dir_all(usual.cache.join(leaf)).unwrap();
        }
        put(&usual.cache.join("ccache/ccache.conf"));
        put(&usual.cache.join("ccache/other/CACHEDIR.TAG"));
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        c.developer_caches();
        assert_eq!(
            c.rules.iter().map(|r| &r.path).collect::<HashSet<_>>(),
            expected.iter().collect()
        );
    }

    #[test]
    fn developer_scans_skip_protected_folders_links_non_directories_and_cancelled_work() {
        use std::os::unix::fs::symlink;
        let (_guard, mut loc) = fixture();
        let (cache, config, home) = {
            let usual = loc.usual();
            (
                usual.cache.clone(),
                usual.config.clone(),
                usual.home.clone(),
            )
        };
        let pip = cache.join("pip");
        fs::create_dir_all(&pip).unwrap();
        loc.personal.push(pip.join("Documents"));
        put(&cache.join("yarn"));
        let editor = config.join("Code");
        fs::create_dir_all(editor.join("Cache")).unwrap();
        loc.downloads = Some(editor);
        fs::create_dir_all(home.join("outside/artifacts")).unwrap();
        symlink(home.join("outside"), cache.join("pypoetry")).unwrap();
        symlink(&pip, cache.join("go-build")).unwrap();
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        c.developer_caches();
        assert!(c.rules.is_empty(), "{:?}", c.rules);
        loc.personal.clear();
        stop.store(true, Ordering::Relaxed);
        let mut c = catalogue(&loc, &stop);
        c.developer_caches();
        assert!(c.rules.is_empty());
    }

    #[test]
    fn docker_is_only_asked_on_this_computer() {
        let sockets = docker_sockets(Path::new("/home/ann"), Some("/run/user/1000".into()));
        assert_eq!(sockets.len(), 4);
        assert!(sockets.iter().all(|path| path.is_absolute()));
        let (_guard, loc) = fixture();
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        fs::create_dir_all(&loc.usual().cache).unwrap();
        let path = loc.usual().cache.clone();
        let rule = c
            .add(
                DEVELOPERS,
                "Docker",
                "",
                path,
                Action::DockerCache,
                false,
                0,
                0,
            )
            .unwrap();
        // Without a size that Docker told, there is nothing to remove.
        let refused = prune_docker_cache(rule).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }
}

#[cfg(test)]
mod extended_tests {
    use super::*;
    use crate::Core::catalog::catalogue_fixtures::{catalogue, fixture};

    #[test]
    fn only_tracked_remote_maven_packages_are_rebuildable() {
        let (_guard, loc) = fixture();
        let root = loc.home().join(".m2/repository");
        let folder = root.join("org/example/test/2.0");
        fs::create_dir_all(&folder).unwrap();
        let jar = folder.join("test-2.0.jar");
        fs::write(&jar, b"archive").unwrap();
        let stop = AtomicBool::new(false);
        let mut c = catalogue(&loc, &stop);
        c.developer_caches();
        let rule = c.rules.iter().find(|r| r.label == "Maven").unwrap();
        assert!(!accepts_cache_file(rule, &jar));
        let record = folder.join("_remote.repositories");
        for (data, expected) in [
            ("test-2.0.jar>central=", true),
            ("test-2.0.jar>=", false),
            ("test-2.0.jar>central=\ntest-2.0.jar>=", false),
            ("test-2.0.pom>central=", false),
            ("# comment\ntest-2.0.jar>repo1=", true),
        ] {
            fs::write(&record, data).unwrap();
            assert_eq!(accepts_cache_file(rule, &jar), expected);
            assert!(!accepts_cache_file(rule, &record));
        }
        assert!(!accepts_cache_file(rule, &folder.join("settings.xml")));
    }

    #[test]
    fn named_package_stores_preserve_settings_and_browser_profiles() {
        let (_guard, loc) = fixture();
        let usual = loc.usual();
        let (home, cache) = (&usual.home, &usual.cache);
        let cases = [
            (
                home,
                ".nuget/packages",
                "sample/2.1.0/lib/sdk.dll",
                "settings/keys.txt",
            ),
            (
                home,
                ".bun/install/cache",
                "demo@1.2.0/lib/index.js",
                "config.toml",
            ),
            (&usual.data, "pnpm/store", "v3/files/ff/12345", "store.json"),
            (
                cache,
                "uv",
                "wheels-v3/registry/archive.whl",
                "git-v1/source/main.py",
            ),
            (
                cache,
                "deno",
                "npm/registry/package/mod.ts",
                "location_data/12ab/local_storage",
            ),
            (
                cache,
                "vcpkg/archives",
                "aa/aa1234567890abcdef1234567890abcdef123456.zip",
                "config.zip",
            ),
            (
                cache,
                "ms-playwright",
                "chromium-1234/chrome-linux/chrome",
                "chromium-1234/Profile 1/History",
            ),
            (
                cache,
                "Cypress",
                "14.1.2/Cypress/Cypress",
                "14.1.2/Cypress/Default/History",
            ),
            (
                cache,
                "puppeteer",
                "chrome/linux-123.2.3.1/chrome-linux64/chrome",
                "chrome/linux-123.2.3.1/User Data/History",
            ),
            (
                cache,
                "selenium",
                "chromedriver/linux64/124.1.1/chromedriver",
                "chromedriver/linux64/124.1.1/Cookies",
            ),
        ];
        for (base, root, _, _) in cases {
            fs::create_dir_all(base.join(root)).unwrap();
        }
        let stop = AtomicBool::new(false);
        {
            let mut c = catalogue(&loc, &stop);
            c.developer_caches();
            assert_eq!(c.rules.len(), cases.len());
            for (base, root, yes, no) in cases {
                let rule = c.rules.iter().find(|r| r.path == base.join(root)).unwrap();
                assert!(
                    accepts_cache_file(rule, &rule.path.join(yes)),
                    "{root}/{yes}"
                );
                assert!(!accepts_cache_file(rule, &rule.path.join(no)));
                if root == ".nuget/packages" {
                    for private in [
                        "profile/places.sqlite",
                        "cache/COOKIES.SQLITE-WAL",
                        "User Data/notes.txt",
                        "profile/History-journal",
                        "profile/Login Data",
                    ] {
                        let file = rule.path.join("sample/2.1.0").join(private);
                        assert!(!accepts_cache_file(rule, &file), "{private}");
                    }
                }
                assert!(!accepts_cache_file(rule, &rule.path.join("..").join(yes)));
                assert!(rule.requires_review() && !rule.default_selected && !rule.weekly());
            }
        }
    }

    #[test]
    fn docker_estimate_is_only_from_positive_reclaimable_build_cache() {
        assert_eq!(
            docker_bytes("Images|16GB (20%)\r\nBuild Cache|1.25GB (98%)\r\n"),
            Some(1_250_000_000)
        );
        assert_eq!(
            docker_bytes("Build Cache|512 MiB (100%)"),
            Some(536_870_912)
        );
        for line in [
            "Images|20GB",
            "Build Cache|0B",
            "Build Cache|NaN",
            "Build Cache|-4GB",
            "Build Cache|3e9",
            "Containers|1.2GB",
        ] {
            assert!(docker_bytes(line).is_none(), "{line}");
        }
    }
}
