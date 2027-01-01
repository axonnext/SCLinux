//! Browsers and apps that keep caches, and where they do. Only folders with
//! these exact names are listed. Sign-ins, messages, settings and what
//! people saved are beside them. Each place is looked for in the account's own
//! folders and in those of every app from Flatpak and Snap.
use super::*;

const BROWSERS: &str = "Browsers";
const APPLICATIONS: &str = "Applications";

/// Browsers that are made from Chromium. Their folders have the same name
/// among the settings, where the profiles are, and among the caches.
const CHROMIUM: [(&str, &str); 29] = [
    ("Google Chrome", "google-chrome"),
    ("Google Chrome", "google-chrome-beta"),
    ("Google Chrome", "google-chrome-unstable"),
    ("Google Chrome", "google-chrome-canary"),
    ("Google Chrome", "google-chrome-for-testing"),
    ("Chromium", "chromium"),
    ("Microsoft Edge", "microsoft-edge"),
    ("Microsoft Edge", "microsoft-edge-beta"),
    ("Microsoft Edge", "microsoft-edge-dev"),
    ("Microsoft Edge", "microsoft-edge-canary"),
    ("Brave", "BraveSoftware/Brave-Browser"),
    ("Brave", "BraveSoftware/Brave-Browser-Beta"),
    ("Brave", "BraveSoftware/Brave-Browser-Nightly"),
    ("Brave Origin", "BraveSoftware/Brave-Origin"),
    ("Vivaldi", "vivaldi"),
    ("Vivaldi", "vivaldi-snapshot"),
    ("Opera", "opera"),
    ("Opera", "opera-beta"),
    ("Opera", "opera-developer"),
    ("Opera", "opera-stable"),
    ("Yandex Browser", "yandex-browser"),
    ("Yandex Browser", "yandex-browser-beta"),
    ("Naver Whale", "naver-whale"),
    ("Helium", "net.imput.helium"),
    ("Thorium", "thorium"),
    ("Slimjet", "slimjet"),
    ("Iridium", "iridium"),
    ("Cromite", "cromite"),
    ("Ulaa", "ulaa"),
];

/// Browsers that are made from Firefox, with the folder that has a cache for
/// each profile.
const GECKO: [(&str, &str); 13] = [
    ("Mozilla Firefox", "mozilla/firefox"),
    ("LibreWolf", "librewolf"),
    ("Floorp", "floorp"),
    ("Waterfox", "waterfox"),
    ("Zen Browser", "zen"),
    ("Mullvad Browser", "mullvad/mullvadbrowser"),
    ("Pale Moon", "moonchild productions/pale moon"),
    ("Basilisk", "basilisk-dev/basilisk"),
    ("Basilisk", "moonchild productions/basilisk"),
    ("SeaMonkey", "mozilla/seamonkey"),
    ("GNU IceCat", "mozilla/icecat"),
    ("Midori", "midori"),
    ("Thunderbird", "thunderbird"),
];

/// Browsers with an engine of their desktop.
const OTHERS: [(&str, &str); 4] = [
    ("GNOME Web", "epiphany"),
    ("Falkon", "falkon"),
    ("Konqueror", "konqueror"),
    ("qutebrowser", "qutebrowser"),
];

/// Apps with the caches of a browser right in the folder for their settings.
const WEB_APPS: [(&str, &str); 58] = [
    ("Discord", "discord"),
    ("Discord PTB", "discordptb"),
    ("Discord Canary", "discordcanary"),
    ("Vesktop", "vesktop/sessionData"),
    ("WebCord", "WebCord"),
    ("Legcord", "legcord"),
    ("Slack", "Slack"),
    ("Teams for Linux", "teams-for-linux"),
    ("Microsoft Teams Classic", "Microsoft/Microsoft Teams"),
    ("Skype", "skypeforlinux"),
    ("Signal", "Signal"),
    ("Element", "Element"),
    ("Mattermost", "Mattermost"),
    ("Rocket.Chat", "Rocket.Chat"),
    ("QQ", "QQ"),
    ("Ferdium", "Ferdium"),
    ("Franz", "Franz"),
    ("Rambox", "rambox"),
    ("Notion", "Notion"),
    ("Obsidian", "obsidian"),
    ("Logseq", "Logseq"),
    ("Joplin", "Joplin"),
    ("Standard Notes", "Standard Notes"),
    ("Anytype", "anytype"),
    ("Todoist", "Todoist"),
    ("Typora", "Typora"),
    ("Mark Text", "marktext"),
    ("Zettlr", "Zettlr"),
    ("draw.io", "draw.io"),
    ("Figma", "figma-linux"),
    ("Figma", "Figma"),
    ("Claude", "Claude"),
    ("ChatGPT", "ChatGPT"),
    ("GitHub Desktop", "GitHub Desktop"),
    ("GitKraken", "GitKraken"),
    ("Postman", "Postman"),
    ("Insomnia", "Insomnia"),
    ("Bruno", "bruno"),
    ("Beekeeper Studio", "beekeeper-studio"),
    ("MongoDB Compass", "MongoDB Compass"),
    ("Unity Hub", "unityhub"),
    ("Dropbox", "Dropbox"),
    ("Bitwarden", "Bitwarden"),
    ("Proton Mail", "Proton Mail"),
    ("Proton Pass", "Proton Pass"),
    ("Tutanota", "tutanota-desktop"),
    ("TIDAL", "tidal-hifi"),
    ("Deezer", "deezer-desktop"),
    ("YouTube Music", "YouTube Music"),
    ("FreeTube", "FreeTube"),
    ("Stremio", "stremio"),
    ("LosslessCut", "LosslessCut"),
    ("Heroic Games Launcher", "heroic"),
    ("itch", "itch"),
    ("CurseForge", "CurseForge"),
    ("balenaEtcher", "balenaEtcher"),
    ("Termius", "Termius"),
    ("Antares SQL", "antares"),
];

/// Apps that show their pages with a browser of their own. It has a folder
/// with profiles, like Chrome has, or with one.
const WEB_VIEWS: [(&str, In, &str); 5] = [
    (
        "OBS Studio",
        In::Config,
        "obs-studio/plugin_config/obs-browser",
    ),
    ("Minecraft Launcher", In::Home, ".minecraft/webcache2"),
    ("Zoom", In::Home, ".zoom/data/cefcache"),
    ("NetEase Cloud Music", In::Cache, "netease-cloud-music"),
    ("WeChat", In::Home, ".xwechat/radium/web"),
];

/// Folders that only have copies of something the app gets again.
const FOLDERS: [(&str, In, &str); 25] = [
    ("Telegram", In::Data, "TelegramDesktop/tdata/temp"),
    ("Telegram", In::Data, "TelegramDesktop/tdata/dumps"),
    ("VLC media player", In::Cache, "vlc/art"),
    ("mpv", In::Cache, "mpv"),
    ("yt-dlp", In::Cache, "yt-dlp"),
    ("Kodi", In::Home, ".kodi/temp"),
    ("Plex", In::Cache, "plex"),
    ("Zoom", In::Cache, "zoom"),
    ("WPS Office", In::Data, "Kingsoft/office6/cache"),
    (
        "Tencent Meeting",
        In::Data,
        "wemeetapp/Global/Data/WebkitCacheData",
    ),
    ("WeChat", In::Home, ".xwechat/radium/WmpfCache"),
    ("Rhythmbox", In::Cache, "rhythmbox"),
    ("Strawberry", In::Cache, "strawberry"),
    ("Lutris", In::Cache, "lutris"),
    ("Bottles", In::Data, "bottles/temp"),
    ("Prism Launcher", In::Data, "PrismLauncher/cache"),
    ("Minigalaxy", In::Cache, "minigalaxy"),
    ("Wine", In::Cache, "wine"),
    ("Winetricks", In::Cache, "winetricks"),
    ("ProtonUp-Qt", In::Cache, "pupgui2"),
    ("Protontricks", In::Cache, "protontricks"),
    ("GNOME Software", In::Cache, "gnome-software"),
    ("KDE Discover", In::Cache, "discover"),
    ("Warehouse", In::Cache, "warehouse"),
    ("Flatpak", In::Cache, "flatpak"),
];

/// Reports that apps write for their makers. The newest ones can still help
/// with a problem.
const REPORTS: [(&str, In, &str); 7] = [
    ("OBS Studio", In::Config, "obs-studio/logs"),
    ("OBS Studio", In::Config, "obs-studio/profiler_data"),
    ("OBS Studio", In::Config, "obs-studio/crashes"),
    ("Zoom", In::Home, ".zoom/logs"),
    ("Slack", In::Config, "Slack/logs"),
    ("Tencent Meeting", In::Data, "wemeetapp/Global/Logs"),
    ("WPS Office", In::Data, "Kingsoft/office6/log"),
];
const REPORT_DAYS: u64 = 14;

const DUMPS: &str = "Application crash dumps";

/// What is written after a crash. Reports that were sent already are in a
/// folder beside those that weren't.
pub(super) const CRASHES: [(&str, In, &str); 9] = [
    (DUMPS, In::Home, ".mozilla/firefox/Crash Reports/pending"),
    (DUMPS, In::Home, ".mozilla/firefox/Crash Reports/submitted"),
    (DUMPS, In::Config, "mozilla/firefox/Crash Reports/pending"),
    (DUMPS, In::Config, "mozilla/firefox/Crash Reports/submitted"),
    (DUMPS, In::Home, ".thunderbird/Crash Reports/pending"),
    (DUMPS, In::Home, ".thunderbird/Crash Reports/submitted"),
    (DUMPS, In::Cache, "drkonqi/crashes"),
    (DUMPS, In::Cache, "kcrash-metadata"),
    (DUMPS, In::Home, ".steam/steam/dumps"),
];

/// The programs that have the files of an entry open while they run.
pub(super) fn processes(label: &str) -> &'static [&'static str] {
    match label {
        "Google Chrome" => &["chrome"],
        "Chromium" => &["chromium", "chromium-browser", "chrome"],
        "Microsoft Edge" => &["msedge"],
        "Brave" | "Brave Origin" => &["brave"],
        "Vivaldi" => &["vivaldi-bin"],
        "Opera" => &["opera"],
        "Yandex Browser" => &["yandex_browser"],
        "Naver Whale" => &["whale"],
        "Helium" => &["helium", "chrome"],
        "Thorium" => &["thorium"],
        "Slimjet" => &["slimjet"],
        "Iridium" => &["iridium-browser", "iridium"],
        "Cromite" => &["cromite", "chrome"],
        "Mozilla Firefox" => &["firefox", "firefox-bin", "firefox-esr"],
        "LibreWolf" => &["librewolf", "librewolf-bin"],
        "Floorp" => &["floorp", "floorp-bin"],
        "Waterfox" => &["waterfox", "waterfox-bin"],
        "Zen Browser" => &["zen", "zen-bin"],
        "Mullvad Browser" => &["mullvadbrowser.real", "mullvadbrowser"],
        "Pale Moon" => &["palemoon"],
        "Basilisk" => &["basilisk"],
        "SeaMonkey" => &["seamonkey"],
        "GNU IceCat" => &["icecat"],
        "Midori" => &["midori", "midori-bin"],
        "Thunderbird" => &["thunderbird", "thunderbird-bin", "betterbird"],
        "GNOME Web" => &["epiphany", "epiphany-browser"],
        "Falkon" => &["falkon"],
        "Konqueror" => &["konqueror"],
        "qutebrowser" => &["qutebrowser"],
        "Discord" => &["Discord", "discord"],
        "Discord PTB" => &["DiscordPTB", "discord-ptb"],
        "Discord Canary" => &["DiscordCanary", "discord-canary"],
        "Vesktop" => &["vesktop", "vesktop.bin"],
        "WebCord" => &["webcord"],
        "Legcord" => &["legcord"],
        "Slack" => &["slack"],
        "Teams for Linux" => &["teams-for-linux"],
        "Microsoft Teams Classic" => &["teams"],
        "Skype" => &["skypeforlinux"],
        "Signal" => &["signal-desktop"],
        "Element" => &["element-desktop"],
        "Mattermost" => &["mattermost-desktop"],
        "Rocket.Chat" => &["rocketchat-desktop"],
        "QQ" => &["qq"],
        "WeChat" => &["wechat", "WeChatAppEx"],
        "Telegram" => &["telegram-desktop", "Telegram", "telegram"],
        "Zoom" => &["zoom"],
        "Ferdium" => &["ferdium"],
        "Franz" => &["franz"],
        "Rambox" => &["rambox"],
        "Notion" => &["notion-app", "notion"],
        "Obsidian" => &["obsidian"],
        "Logseq" => &["Logseq", "logseq"],
        "Joplin" => &["joplin", "@joplinapp-desktop"],
        "Standard Notes" => &["standard-notes"],
        "Anytype" => &["anytype"],
        "Todoist" => &["todoist"],
        "Typora" => &["typora", "Typora"],
        "Mark Text" => &["marktext"],
        "Zettlr" => &["zettlr", "Zettlr"],
        "draw.io" => &["drawio"],
        "Figma" => &["figma-linux"],
        "Claude" => &["claude-desktop"],
        "ChatGPT" => &["chatgpt"],
        "GitHub Desktop" => &["github-desktop"],
        "GitKraken" => &["gitkraken"],
        "Postman" => &["postman"],
        "Insomnia" => &["insomnia"],
        "Bruno" => &["bruno"],
        "Beekeeper Studio" => &["beekeeper-studio"],
        "MongoDB Compass" => &["mongodb-compass", "MongoDB Compass"],
        "Unity Hub" => &["unityhub-bin", "unityhub"],
        "Dropbox" => &["dropbox"],
        "Bitwarden" => &["bitwarden", "bitwarden-app"],
        "Proton Mail" => &["proton-mail", "Proton Mail"],
        "Proton Pass" => &["proton-pass", "Proton Pass"],
        "Tutanota" => &["tutanota-desktop", "tutanota-desktop-linux.AppImage"],
        "TIDAL" => &["tidal-hifi"],
        "Deezer" => &["deezer-desktop", "deezer"],
        "YouTube Music" => &["youtube-music"],
        "FreeTube" => &["freetube"],
        "Stremio" => &["stremio"],
        "LosslessCut" => &["losslesscut"],
        "Spotify" | "Spotify streaming cache" => &["spotify"],
        "Plex" => &["plex", "Plex"],
        "Kodi" => &["kodi.bin", "kodi-x11", "kodi-wayland"],
        "VLC media player" => &["vlc"],
        "mpv" => &["mpv"],
        "Rhythmbox" => &["rhythmbox"],
        "Strawberry" => &["strawberry"],
        "OBS Studio" => &["obs"],
        "WPS Office" => &["wps", "et", "wpp"],
        "Tencent Meeting" => &["wemeetapp"],
        "NetEase Cloud Music" => &["netease-cloud-music"],
        "Heroic Games Launcher" => &["heroic"],
        "itch" => &["itch"],
        "CurseForge" => &["curseforge"],
        "Lutris" => &["lutris", "lutris-wrapper"],
        "Bottles" => &["bottles"],
        "Prism Launcher" => &["prismlauncher"],
        "Minecraft Launcher" => &["minecraft-launcher"],
        "Steam browser cache" => &["steam", "steamwebhelper"],
        "balenaEtcher" => &["balena-etcher", "balenaEtcher"],
        "Termius" => &["termius-app"],
        "GNOME Software" => &["gnome-software"],
        "KDE Discover" => &["plasma-discover"],
        "Visual Studio Code" => &["code", "code-oss"],
        "Visual Studio Code Insiders" => &["code-insiders"],
        "VSCodium" => &["codium", "vscodium"],
        "Cursor" => &["cursor"],
        "Windsurf" => &["windsurf"],
        "Zed" => &["zed-editor", "zed"],
        "Docker Desktop" => &["docker-desktop", "Docker Desktop"],
        "Android Studio" => &["studio"],
        "IntelliJ IDEA" => &["idea"],
        "PyCharm" => &["pycharm"],
        "WebStorm" => &["webstorm"],
        "PhpStorm" => &["phpstorm"],
        "GoLand" => &["goland"],
        "Rider" => &["rider"],
        "CLion" => &["clion"],
        "RustRover" => &["rustrover"],
        "DataGrip" => &["datagrip"],
        "RubyMine" => &["rubymine"],
        "DataSpell" => &["dataspell"],
        "LM Studio" => &["lm-studio", "LM Studio"],
        "GPT4All" => &["chat"],
        "ComfyUI" => &["comfyui", "ComfyUI"],
        "Ollama" => &["ollama"],
        "Jan" => &["Jan", "jan"],
        _ => &[],
    }
}

/// Note which entries belong to a program that is open.
pub(super) fn mark_running(rows: &mut [Rule], names: &HashSet<String>) {
    for rule in rows {
        if !matches!(
            rule.group.as_str(),
            APPLICATIONS | BROWSERS | DEVELOPERS | MODELS
        ) {
            continue;
        }
        // An AI model has the name of the app before its own.
        let label = rule
            .label
            .split_once(" — ")
            .map_or(&*rule.label, |(app, _)| app);
        rule.running = processes(label).iter().any(|name| names.contains(*name));
    }
}

impl Catalogue<'_> {
    // Only Steam has an explicit whole-profile rule.
    pub(super) fn launcher_profile(&mut self, label: &str, path: PathBuf) {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            self.add(
                APPLICATIONS,
                label,
                LAUNCHER_DETAIL,
                path,
                Action::LauncherProfile,
                false,
                0,
                0,
            );
        }
    }

    /// A folder that a browser keeps its profiles in, with what they share.
    fn browser_data(&mut self, group: &str, label: &str, root: &Path) {
        for profile in directories(root, self.stop) {
            let name = profile.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if chromium_profile(&profile) {
                self.web_cache(group, label, &profile);
            } else if name.strip_prefix("Profile ").is_some_and(|suffix| {
                !suffix.trim().is_empty()
                    && !suffix.split(|c: char| !c.is_alphanumeric()).any(|word| {
                        ["backup", "backups", "archive", "archives", "copy", "old"]
                            .iter()
                            .any(|w| word.eq_ignore_ascii_case(w))
                    })
            }) {
                // Chromium also accepts named profile directories. A prefix
                // alone could identify a backup or unrelated user folder.
                // Check the profile marker without reading any preferences.
                let recognised = observe(&profile, |_| {
                    let m = fs::symlink_metadata(profile.join("Preferences"))?;
                    Ok(m.is_file())
                });
                if matches!(recognised, Ok(true)) {
                    for leaf in CACHE_NAMES.into_iter().chain(GRAPHICS_NAMES) {
                        self.add(
                            group,
                            label,
                            REBUILT,
                            profile.join(leaf),
                            Action::Tree,
                            true,
                            0,
                            0,
                        );
                    }
                }
            } else if GRAPHICS_NAMES.contains(&name)
                || ["component_crx_cache", "extensions_crx_cache"].contains(&name)
            {
                // Only what all profiles share belongs at this level.
                self.cache(group, label, profile);
            } else if matches!(name, "Crash Reports" | "Crashpad") {
                self.crashpad(&profile);
            }
        }
    }

    /// The reports of Chromium's own crash handler, without its settings.
    fn crashpad(&mut self, root: &Path) {
        for state in ["completed", "pending", "new"] {
            self.add(
                "Crash reports",
                DUMPS,
                "Diagnostic files saved after a crash.",
                root.join(state),
                Action::Tree,
                true,
                0,
                0,
            );
        }
    }

    pub(super) fn browsers(&mut self) {
        let loc = self.loc;
        for shelf in &loc.shelves {
            for (label, name) in CHROMIUM {
                let settings = shelf.config.join(name);
                self.browser_data(BROWSERS, label, &settings);
                // The snap of Chromium has its profiles beside the folders
                // for settings. In a home folder, that could be anything.
                if !shelf.app.is_empty() {
                    self.browser_data(BROWSERS, label, &shelf.home.join(name));
                }
                // What is in the cache belongs to a profile of the same name.
                let cache = shelf.cache.join(name);
                for profile in directories(&cache, self.stop) {
                    self.web_cache(BROWSERS, label, &profile);
                }
                // Opera has its only profile right there.
                self.web_cache(BROWSERS, label, &cache);
                if label == "Opera" {
                    self.web_cache(BROWSERS, label, &settings);
                }
            }
            for (label, name) in GECKO {
                let group = if label == "Thunderbird" {
                    APPLICATIONS
                } else {
                    BROWSERS
                };
                for profile in directories(&shelf.cache.join(name), self.stop) {
                    self.cache(group, label, profile.join("cache2"));
                    self.cache(group, label, profile.join("startupCache"));
                }
            }
            for (label, name) in OTHERS {
                self.cache(BROWSERS, label, shelf.cache.join(name));
            }
        }
    }

    fn spotify(&mut self, root: &Path) {
        let browser = root.join("Browser");
        self.web_cache(APPLICATIONS, "Spotify", &browser);
        // Spotify can keep a separate web view per account. Do not treat
        // Browser, an account directory, Storage or an offline library as cache.
        for profile in directories(&browser, self.stop) {
            let name = profile.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if web_leaf(name) || private_web_data(name) {
                continue;
            }
            if chromium_profile(&profile) {
                self.web_cache(APPLICATIONS, "Spotify", &profile);
            } else {
                // The account name is variable, so require a Chromium disk cache
                // signature. Never give an inferred profile read-only override.
                let marker = profile.join("Cache/Cache_Data");
                if trusted(&marker) && marker.is_dir() {
                    for leaf in CACHE_NAMES.into_iter().chain(GRAPHICS_NAMES) {
                        self.ordinary_app_cache("Spotify", profile.join(leaf));
                    }
                }
            }
        }
        self.ordinary_app_cache("Spotify streaming cache", root.join("Data"));
        // Newer versions have the caches of all accounts in one place.
        self.browser_data(APPLICATIONS, "Spotify", root);
    }

    /// An app that was made with Electron. Each of its partitions has caches.
    fn web_app(&mut self, label: &str, root: &Path) {
        if cancelled(self.stop) || !trusted(root) {
            return;
        }
        self.web_cache(APPLICATIONS, label, root);
        for partition in directories(&root.join("Partitions"), self.stop) {
            self.web_cache(APPLICATIONS, label, &partition);
        }
        self.crashpad(&root.join("Crashpad"));
    }

    pub(super) fn apps(&mut self) {
        let loc = self.loc;
        for shelf in &loc.shelves {
            for (label, name) in WEB_APPS {
                self.web_app(label, &shelf.config.join(name));
            }
            for (label, place, path) in WEB_VIEWS {
                let root = shelf.folder(place).join(path);
                self.web_cache(APPLICATIONS, label, &root);
                self.browser_data(APPLICATIONS, label, &root);
                for profile in directories(&root.join("profiles"), self.stop) {
                    self.web_cache(APPLICATIONS, label, &profile);
                }
            }
            for (label, place, path) in FOLDERS {
                self.ordinary_app_cache(label, shelf.folder(place).join(path));
            }
            for (label, place, path) in REPORTS {
                self.add(
                    APPLICATIONS,
                    label,
                    "Logs from more than 14 days ago.",
                    shelf.folder(place).join(path),
                    Action::Tree,
                    true,
                    REPORT_DAYS,
                    0,
                );
            }
            // Telegram has one for each account.
            for account in directories(&shelf.data.join("TelegramDesktop/tdata"), self.stop) {
                let name = account.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.starts_with("user_data") {
                    for leaf in ["cache", "media_cache"] {
                        self.ordinary_app_cache("Telegram", account.join(leaf));
                    }
                }
            }
            self.spotify(&shelf.cache.join("spotify"));
            self.app_updates(&shelf.cache);
        }
    }

    /// Apps that were made with Electron keep the files of their last update,
    /// so that they only have to download what is different in the next one.
    fn app_updates(&mut self, caches: &Path) {
        for folder in directories(caches, self.stop) {
            let name = folder.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.len() > 8
                && name.ends_with("-updater")
                && fs::symlink_metadata(folder.join("pending")).is_ok_and(|m| m.is_dir())
            {
                self.add(
                    APPLICATIONS,
                    "Old app updates",
                    "Updates that were installed already. The next update is downloaded in full.",
                    folder,
                    Action::Tree,
                    false,
                    7,
                    0,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
