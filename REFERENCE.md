# SpaceClarity 0.50.7 reference for Linux

[Project overview](README.md) · [Cleanup](#review-a-cleanup) · [Administrator access](#administrator-access) · [Projects](#project-build-files-and-developer-caches) · [Disk Atlas](#disk-atlas-and-reports) · [Reports](#read-reports) · [Storage](#storage-and-privacy) · [System](#right-click-menu-and-startup-items) · [Settings](#settings-and-background-checks) · [Command line](#command-line) · [Verification](#verification)

This reference describes SpaceClarity as the [packages](README.md#install-on-linux) install it. For a copy of the source, start with the [build instructions](README.md#build-from-source).

SpaceClarity shows what fills a drive and lets you review every cleanup before anything is deleted. The scanner, the cleanup, the reports and everything that talks to the system are written in Rust. Slint turns the [window](src/SpaceClarity/MainWindow) and [control](src/SpaceClarity/Controls) definitions into Rust when SpaceClarity is built, and draws the window in software, so it doesn’t need a driver for the graphics card.

## Start here

Choose **Settings → Open Help**, or **SpaceClarity Help** in the applications menu, to open the [illustrated guide](SpaceClarity-Help.html) in your web browser. It works offline. Select any screenshot to enlarge it.

The package puts three entries into the applications menu: **SpaceClarity**, **SpaceClarity Help** and **Uninstall SpaceClarity**. In a terminal, SpaceClarity is called `spaceclarity`. The [packaging notes](packaging/README.md#what-they-install) list every file and where it goes.

To repair an installation, install the same package again.

| System | Command |
| --- | --- |
| Ubuntu, Linux Mint, Debian | `sudo apt install --reinstall ./SpaceClarity-0.50.7-Linux-x64.deb` |
| Fedora | `sudo dnf reinstall ./SpaceClarity-0.50.7-Linux-x64.rpm` |
| openSUSE | `sudo zypper install --force --allow-unsigned-rpm ./SpaceClarity-0.50.7-Linux-x64.rpm` |

One window runs for each account. Opening SpaceClarity again shows the window that is open already. A demo and a report in a window of its own don’t count.

Settings, history, reports and everything else that SpaceClarity writes are in your home folder. Uninstalling keeps these files, and a later installation uses them again. See [Storage and privacy](#storage-and-privacy).

## Licence

Choose **About → Read GPLv3** to open the [full licence](GPLv3.html) in your web browser, also without an internet connection. The [plain-text copy](LICENSE) is in the same folder.

SpaceClarity is free software. You may redistribute it and modify it under the [GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`). It comes without warranty, to the extent permitted by law.

This build uses Slint under its GPL-3.0-only option. The [third-party notices](ThirdParty.txt) preserve the terms for dependencies, typefaces and artwork, including the MIT or Apache-2.0 choice for `serde_axon` 1.2.0 and the MIT notice of Roomy.

## Version numbering

SpaceClarity uses **major.minor.bugfix**. The versions for Linux and Windows with the same number belong together. See the [change log](CHANGELOG.md) for the release history.

## Review a cleanup

1. On [Home](docs/01-home.png), choose **Scan My PC**. [Looking Around Your PC…](docs/02-scanning.png) shows the current location and a running total. The checklist has the same 16 categories on every computer and stays visible for at least five seconds. Choose **Cancel Scan** to stop early.
2. When the heading changes to [Scan Complete](docs/02b-scan-complete.png), the button changes to **View Results**. If **Report Saved** appears, choose **Close** or press **Escape**. The message “No files were removed.” confirms that the scan left your files alone. Choose **View Results** to open **Safe to Clean**.
3. Review [categories and sizes](docs/03-results.png). [Expand a downloads category](docs/04-review.png) to select individual files. Expand the [Trash](docs/03b-trash.png) and check only the items you want to remove. Look at [Leftover App Folders](docs/04d-app-folders.png) yourself before you select any. Under **App Caches**, leave Steam’s web cache unchecked to keep its cookies and saved sessions.
4. Choose **Review Cleanup**. Read the [confirmation list](docs/04b-confirm.png), which says for each item whether it is deleted permanently, goes to the Trash or is handed over to another program. Choose **Cancel** to revise the selection or **Clean Selected Items** to proceed.
5. Follow the [cleanup progress](docs/06-cleaning.png). Quick cleanups take about five seconds. **Stop Cleanup** stops further work where possible. Changes already made stay in effect. The [finished screen](docs/06b-cleanup-complete.png) stays open until you choose **View Cleanup Results**.
6. Check [Cleanup Results](docs/07-done.png). If anything was skipped, choose [View Skipped Items](docs/07b-skipped-items.png) to see what happened and whether another attempt makes sense. The list doesn’t delete or retry anything.
7. Choose **Preview Result Card** to copy the [PNG receipt](docs/08-share-card.png) or save a dated copy in the account data folder. The card contains totals and drive capacity readings. It omits usernames, paths and the private list of skipped items.

If SpaceClarity can’t find the folders of your account, the scan stops and shows an error. Failed or cancelled scans skip the summary.

The results separate permanently removed bytes, files moved to the Trash, requests sent to other programs and skipped items. Sizes are the space that files take up on the drive, and a file with several names counts once. Compression, snapshots and what other programs write at the same time can make the change in free space differ from the total.

### What the scanner checks

| Category | What to review |
| --- | --- |
| AI Models | Models that [13 programs](#ai-models) have on this computer, each with its size. |
| App Caches | Cache folders of [87 apps and game launchers](#which-browsers-and-apps-does-spaceclarity-know), such as Discord, Slack, Spotify, Telegram and Lutris, logs that some of them keep for more than 14 days, and **Old App Updates**. Steam’s web cache starts unchecked, because clearing it can sign you out. So do old updates. |
| Browser Caches | Cache folders of [30 browsers](#which-browsers-and-apps-does-spaceclarity-know), such as Chrome, Chromium, Firefox, Brave, Vivaldi and GNOME Web, for each of their profiles. Passwords, bookmarks, cookies and history aren’t in these folders. |
| Crash Reports | Dumps that Firefox, Thunderbird, browsers made from Chromium, KDE and Steam keep after a crash. |
| [Developer Caches](docs/03e-developer-caches.png) | Package, compiler, editor and rendering caches. Close the tools first. You may need to download packages again. |
| Graphics Shader Caches | Mesa, NVIDIA, AMD, Intel, Qt and Steam. Games may stutter briefly while they make deleted shaders again. |
| Large Downloads | Other files of at least 250 MiB in Downloads and its subfolders that nobody has opened or changed for 30 days. |
| Leftover App Folders | Folders of apps that don’t seem to be installed any more. [How they are found](#leftover-app-folders). |
| Old Installers | Packages and installers directly in Downloads, such as `.deb`, `.rpm`, `.flatpakref`, `.run` and `.exe` files, that were added or changed at least seven days ago. |
| [Old System Files](docs/03h-old-system-files.png) | [Old logs, kernels, Flatpak runtimes and Snap versions](#old-system-files). |
| [Project Build Files](docs/03d-project-build-files.png) | Files that [31 tools](#project-build-files-and-developer-caches) made while they built a project, unchanged for at least seven days. |
| Steam Games | Games of at least 1 GiB that were last played at least 60 days ago, and those without a play date. Steam opens its own window to uninstall them. |
| [System Leftovers](docs/03c-system-leftovers.png) | [Downloaded packages, crash dumps and temporary files of the system](#system-leftovers). |
| Temporary Files | Your own files in `/tmp` that were last changed at least a day ago, those in `/var/tmp` after 30 days, and the thumbnails of your file manager. |
| [Trash](docs/03b-trash.png) | Everything in the Trash, on every drive. Nothing is checked. [More about the Trash](#the-trash). |
| [Your Rules](docs/03g-your-rules.png) | Eligible files in each folder you chose, and in its subfolders if the rule says so. |

Browser Caches, App Caches, Temporary Files, Crash Reports and Graphics Shader Caches start checked, apart from the exceptions in the table. Everything else starts unchecked.

Apps from Flatpak and Snap keep their files in folders of their own, `~/.var/app` and `~/snap`. SpaceClarity looks there for the same caches as in your home folder.

**Each file is checked again right before it goes.** SpaceClarity compares its identity, place, size and time of the last change with what you reviewed. Files that were changed or replaced since then are skipped, and so are files that a program has open. A link goes without what it leads to. If a file has another name somewhere else, its contents stay there and the one that goes isn’t counted as freed space. If something can’t go to the Trash, that never turns into permanent deletion without your yes.

**Names appear exactly as found.** Projects, downloads, app folders and Steam games are listed under their own names, even when a name matches text from the interface, in every language. A character that could hide or reverse part of a name or path, such as a right-to-left override, appears as `�`. Two names that differ only in such a character look the same but stay separate, and cleanup always uses each item’s real path.

**Read-only cache files.** A file is read-only if your account isn’t allowed to write to it. Such files are left out by default. In Settings, turn on **Include Read-Only Files in Rebuildable Caches** and scan again from Home. This applies to the caches of browsers, of apps that show web pages and of graphics drivers, including the rendering caches of supported editors and Docker Desktop. Project build files, package archives, compiler caches and the indexes of development environments keep their read-only files. Locations with read-only files start unchecked, and the confirmation shows how many you selected.

**Choose where downloads go.** In Settings, **Send Downloads and Leftover App Folders to the Trash** starts on. If you switch it off, cleanup permanently deletes what you select in these categories. Other cleanup actions keep their own rules.

**If the Trash can’t take an item,** for example because its drive has no room for one, SpaceClarity asks whether to delete that file or folder permanently. **No** is the default. Decline or close the question to keep the item. With **Yes**, the item is checked once more before it goes.

### Which browsers and apps does SpaceClarity know?

Only cache folders with their exact names are listed. Sign-ins, messages, settings, downloads and everything else that you saved are beside them and stay. While a browser or an app is open, it is marked as running, and files that it has in use are skipped.

* **Browsers.** Chrome, Edge and Brave with their Beta, Dev and other preview releases, and Basilisk, Brave Origin, Chromium, Cromite, Falkon, Floorp, GNOME Web, GNU IceCat, Helium, Iridium, Konqueror, LibreWolf, Midori, Mozilla Firefox, Mullvad Browser, Naver Whale, Opera, Pale Moon, qutebrowser, SeaMonkey, Slimjet, Thorium, Ulaa, Vivaldi, Waterfox, Yandex Browser and Zen Browser.
* **Messages and calls.** Discord with PTB and Canary, Element, Ferdium, Franz, Legcord, Mattermost, Microsoft Teams Classic, QQ, Rambox, Rocket.Chat, Signal, Skype, Slack, Teams for Linux, Telegram, Tencent Meeting, Thunderbird, Vesktop, WebCord, WeChat and Zoom.
* **Work and notes.** Antares SQL, Anytype, Beekeeper Studio, Bitwarden, Bruno, ChatGPT, Claude, draw.io, Dropbox, Figma, GitHub Desktop, GitKraken, Insomnia, Joplin, Logseq, Mark Text, MongoDB Compass, Notion, Obsidian, Postman, Proton Mail, Proton Pass, Standard Notes, Termius, Todoist, Tutanota, Typora, WPS Office and Zettlr.
* **Music and video.** Deezer, FreeTube, Kodi, LosslessCut, mpv, NetEase Cloud Music, OBS Studio, Plex, Rhythmbox, Spotify, Strawberry, Stremio, TIDAL, VLC media player, YouTube Music and yt-dlp. Songs that you downloaded in Spotify stay.
* **Games.** Bottles, CurseForge, Heroic Games Launcher, itch, Lutris, Minecraft Launcher, Minigalaxy, Prism Launcher, Protontricks, ProtonUp-Qt, Steam, Unity Hub, Wine and Winetricks.
* **The system.** balenaEtcher, Flatpak, GNOME Software, KDE Discover and Warehouse.

**Old App Updates** are the downloads that apps made with Electron keep after an update, in folders of `~/.cache` whose names end in `-updater`.

### System Leftovers

These places belong to the whole computer. Nothing in them is checked for you, and cleaning them needs an [administrator’s password](#administrator-access). Places that your account can’t look into are only listed with administrator access. **Deletion is permanent.**

| Location | Which files qualify |
| --- | --- |
| APT, DNF, Zypper, PackageKit and Snap package caches | Packages that were downloaded for an installation and have been there for at least a day. They are downloaded again if they are needed. |
| Pacman package cache | Packages older than 30 days. You need an earlier package to undo an update. |
| System crash dumps | What `systemd-coredump` keeps in `/var/lib/systemd/coredump`. |
| Crash reports (Apport) | Reports in `/var/crash` on Ubuntu and its relatives. |
| Crash reports (ABRT) | Reports in `/var/spool/abrt` on Fedora and its relatives. |
| System temporary files | Files of every account in `/var/tmp` that were last changed at least 30 days ago. |

Removing dumps and reports also removes the information that helps to find out why something crashed. Keep what you still need for that.

### Old System Files

These are left over after updates. Nothing here is checked for you, and apart from Flatpak runtimes of your own account, all of it needs an [administrator’s password](#administrator-access).

| Entry | What it is |
| --- | --- |
| Old logs | Earlier logs in `/var/log` that nothing writes to any more, such as `syslog.2.gz`, older than 14 days. |
| System journal | Closed parts of the journal of systemd, older than 14 days. |
| Linux, with its version | An earlier kernel, with the packages that only it has. The kernel that runs now and the newest other one always stay, so there is a second one to start with if an update goes wrong. |
| A name such as `org.gnome.Platform 46` | A Flatpak runtime that no app uses. It is downloaded again if an app needs it. |
| A name with a number in brackets | An earlier version of a Snap app. You can’t go back to it afterwards. |

SpaceClarity only finds the kernels, runtimes and earlier versions. Your package manager, Flatpak or Snap removes them, and nothing else goes along. Kernels are listed on Debian, Ubuntu, Fedora and their relatives. Systems that come as one image, such as Fedora Silverblue, look after their kernels themselves.

### The Trash

SpaceClarity uses the same Trash as your file manager. Each drive has one of its own. All entries start unchecked, and items that are added while you review stay unchecked. Check your selection in [Review Cleanup](docs/04c-empty-bin.png) before you confirm. Unchecked items stay.

Moving something to the Trash doesn’t free any space until you empty it. Restore items with your file manager.

### Leftover App Folders

SpaceClarity compares the names of everything that is installed with the folders in `~/.cache`, `~/.config`, `~/.local/share` and `~/.local/state`, and with the folders of Flatpak and Snap apps. Installed are the apps in the menu of your desktop, the packages of your package manager, Flatpak and Snap apps, commands and the folders in `/opt`. A folder is offered if it has no match, is at least 50 MiB large and has been untouched for at least 90 days. Folders of the desktop, of browsers and of programs that several apps use are never offered.

A program that you unpacked yourself may still use such a folder. Check the age, open the folder in your file manager and back up any settings, saved games or other personal data you need. These folders start unchecked, and suggested plans can’t select them.

**Unverified App Folders.** If one of the lists of installed apps can’t be read, the folders are in a group of this name instead. Check them with even more care.

### Project Build Files and Developer Caches

Both categories start unchecked. Select the locations you want and choose **Review Cleanup**. Confirming permanently deletes eligible files, even if downloads go to the Trash. Weekly checks skip these categories. **Make Room** leaves them out of suggested plans.

Each project has one entry for each tool that builds it. A Rust project has one for each profile, such as `target/debug` and `target/release`.

#### Which projects are scanned?

SpaceClarity looks in the folders `Projects`, `source`, `src`, `repos`, `dev`, `code` and `git` directly in your home folder, whether their names have capital letters or not. It also checks `GitHub` in your Documents folder. To include another location, open [Settings → Cleanup → Project Folders](docs/10d-project-folders.png), choose **Add Folder** and select a project or a folder containing several projects. You can add up to 16 folders. **Remove** takes a folder off this list and leaves its contents in place. Close the list and run **Scan My PC** again after a change.

Choose a folder such as `/mnt/data/Development`. Whole drives, your home folder itself, the folders of the system, network drives and links are excluded. The folder can’t contain or be in Desktop, Documents, Downloads, Music, Pictures, Videos, `~/.cache`, `~/.config` or `~/.local/share`. The only exception is `GitHub` in Documents. The search skips folders that are synchronised with a cloud, such as `Dropbox` or `Nextcloud`, names starting with a dot and the usual folders for dependencies and builds. Choose the project or its parent, even if you only want to clear one build folder.

If you work on a project in `/tmp` and add that folder, its files don’t count as temporary any more.

The search goes up to eight levels below each starting folder and reads several folders at once, as described under [How many threads SpaceClarity uses](#how-many-threads-spaceclarity-uses). It stops after four million files and folders, or 2,000 entries for the list. A saved folder that was deleted or is on a drive that isn’t connected has nothing to clean and is passed over. If another folder can’t be searched, **Project Build Files** says **Partial** on the scan page and a note asks you to check your folders in Settings. The rest of the scan counts as complete, so it is saved and compared as usual.

#### Which generated files qualify?

SpaceClarity checks the project files below without reading their code or running any build scripts. It lists a build once nothing in it has changed for seven days. Until then, the whole build stays off the list, because a tool can’t go on with half of one.

| Tool and its project files | What a cleanup takes |
| --- | --- |
| Autotools · `configure.ac` or `configure.in` | `autom4te.cache` |
| Clojure · `deps.edn` | `.cpcache` |
| CMake · `CMakeLists.txt` | Object files under `CMakeFiles` or in a target’s folder, which ends in `.dir`. The build can be in `build`, in a folder that starts with `cmake-build-` or in `out/build`, and needs a `CMakeCache.txt`. |
| Composer · `composer.json` with `composer.lock` | `vendor`, as a whole |
| Dune · `dune-project` or `dune-workspace` | `_build`, except finished programs |
| Elixir · `mix.exs` | `_build`, except releases, and the folders of its language servers |
| Flutter · `pubspec.yaml` and either `.metadata` or `.flutter-plugins-dependencies` | The builds in `.dart_tool`, what Flutter makes on the way in `build`, and its own copies in the `ephemeral` folders for Linux and Windows |
| Godot · `project.godot` | The imported files and shaders in `.godot`, or `.import` for Godot 3 |
| Gradle · `build.gradle` or `build.gradle.kts` | `.gradle` and `.cxx`, and `classes`, `generated`, `intermediates`, `kotlin`, `kspCaches`, `resources` and `tmp` in `build` |
| Haskell · `stack.yaml`, `cabal.project` or a `.cabal` file | `.stack-work` and `dist-newstyle`, except finished programs |
| Jupyter · `.ipynb` files | The checkpoints in `.ipynb_checkpoints` |
| Leiningen · `project.clj` | `target`, except `.jar` files and finished programs |
| Maven · `pom.xml` | Classes, generated sources, records and test reports in `target` |
| Meson · `meson.build` | Object files in the build folder, whatever its name is |
| Mill · `build.mill`, `build.mill.yaml` or `build.sc` | `out`, except programs, `.jar` files and what programs wrote there |
| .NET · `.csproj`, `.fsproj` or `.vbproj` | `Debug` and `Release` in `obj`, also below a platform such as `obj/x64` |
| Node.js · `package.json` | `node_modules`, as a whole, if the project has a lockfile, and otherwise only the cache in it. Also `.angular/cache`, `.docusaurus`, `.next/cache`, `.nuxt`, `.parcel-cache`, `.svelte-kit` and `.turbo/cache`. |
| Pants · `pants.toml` | `.pants.d` |
| Pixi · `pixi.toml` or `pyproject.toml` with `pixi.lock` | The environments in `.pixi`, each as a whole |
| Python · `pyproject.toml`, `setup.py`, `setup.cfg`, `requirements.txt` or `Pipfile` | `.pyc` and `.pyo` files in the `__pycache__` folders, `.mypy_cache`, `.pytest_cache` and `.ruff_cache`, in one entry for the project. `.tox` and `.nox` have entries of their own. Other virtual environments are left out. |
| Rails · `Gemfile` and `config/application.rb` | `tmp/cache` |
| React Native · `package.json` with an app for Android | What Gradle and CMake make in the `android` folder |
| Rebar3 · `rebar.config` with `rebar.lock` | `_build`, as a whole, except releases |
| Rust · `Cargo.toml` | Everything in `.fingerprint`, `build`, `deps`, `examples` and `incremental` in a profile’s folder, such as `target/debug` or that of a profile of your own, also below a target such as `target/aarch64-unknown-linux-gnu` |
| sbt · `build.sbt` | `target` and `project/target`, except packages and finished programs |
| Swift · `Package.swift` | `.build`, except finished programs and the sources of packages |
| Terraform and OpenTofu · `.terraform.lock.hcl` | The providers in `.terraform` |
| Unity · `Assets` and `ProjectSettings/ProjectVersion.txt` | Unity’s own copies in `Library`, such as `Artifacts`, `Bee`, `PackageCache` and `ShaderCache`. The window’s layout stays. |
| Unreal Engine · `.uproject` or `.uplugin` | `Intermediate/Build` and `DerivedDataCache` |
| Visual Studio · `.sln`, `.slnx` or `.vcxproj` | Object files and records of C and C++ projects, and the caches for IntelliSense and search in `.vs`, in projects that came from Windows. Breakpoints and window layouts stay. |
| Zig · `build.zig` | `.zig-cache` and `zig-cache` |

**How a finished program is recognised.** Programs on Linux have no ending of their own. SpaceClarity looks at how a file begins: one that is complete and may be started stays, and so do the libraries that programs load.

**A folder that Git keeps versions of is never offered.** Some projects have their packages or a finished build in the repository on purpose. SpaceClarity reads the list of names that Git keeps in the `.git` folder. If one of the files in a build folder is on that list, the folder isn’t left over, and it stays off the list. The same goes if the list can’t be read.

#### What is removed from a Rust project?

* The records in `.fingerprint`, or in the `fingerprint` folders of newer versions of Cargo, tell Cargo which parts of a build are finished. They go first. If a later file is in use and has to stay, Cargo still starts over instead of taking the rest for a finished build.
* Then everything else in these five folders goes, whatever its name. Cargo makes all of it again.
* What is beside them stays, such as the programs and libraries you’ve built.

Cargo gives some files in these folders a second name beside them, such as `target/release/app`. The name in the folder goes, and the program stays. Its space only becomes free with the last name, so it doesn’t count.

The [project rules](src/SpaceClarity/Core/catalog/projects.rs) leave source code outside dependency packages, finished programs and unrecognised output alone. SpaceClarity checks each project and the reviewed files again before removal. If one of the records that go first can’t be removed, the rest of that build stays as well.

#### When can I clear installed packages?

**Node.js.** A project needs both `package.json` and one of `package-lock.json`, `npm-shrinkwrap.json`, `yarn.lock`, `pnpm-lock.yaml`, `bun.lock` or `bun.lockb`. The lockfile makes sure that you get the same versions again. Without one, only recognised build caches are eligible.

`node_modules` is offered only if every file in it can go, and if nothing in it has changed for seven days. npm and Yarn take a package for installed as long as its `package.json` is there, so half a package would never be repaired. That is why those files go first.

**Composer, Pixi and Rebar3** work in the same way: only with a lockfile, and only as a whole. The providers of **Terraform** and **OpenTofu** need their lockfile too.

**Install the packages again before you use the project,** for example with `npm ci`, `composer install`, `pixi install`, `rebar3 compile` or `terraform init`. Back up any changes you made inside installed packages first. A package that you work on yourself, with a `.git` folder of its own, stays.

#### Which developer caches qualify?

The [developer cache rules](src/SpaceClarity/Core/catalog/developer.rs) look in the usual places for the current account, and in the folders of apps from Flatpak and Snap. They don’t have the limit of seven days that projects have. Changing **Project Folders** makes no difference to them.

* **Package managers** include npm, pip, Yarn, the HTTP cache of NuGet, Poetry artefacts, Composer package files, Homebrew, Cargo registry archives and rustup downloads. SpaceClarity leaves Cargo’s extracted sources and Git checkouts, installed toolchains and Poetry virtual environments alone.
* **Build tools** include the Gradle local build cache, the Go build cache, sccache, Zig, Bazel, Bazelisk, node-gyp, Electron, electron-builder and pre-commit. For ccache, in `~/.cache/ccache` or `~/.ccache`, only folders named with one hexadecimal digit and containing a `CACHEDIR.TAG` file qualify. The configuration file stays in place.
* **Editors and development environments** include Visual Studio Code and Insiders, VSCodium, Cursor and Windsurf. The scan covers rendering caches, `CachedData` and cached extension installers. Recognised releases of Android Studio, IntelliJ IDEA, PyCharm, WebStorm, PhpStorm, GoLand, Rider, CLion, RustRover, DataGrip, RubyMine and DataSpell contribute only their `caches` and `index` folders. Local history and settings stay in place.

| Additional tool | What SpaceClarity checks |
| --- | --- |
| Maven | In `~/.m2/repository`, archives ending in `.jar`, `.aar`, `.war`, `.ear` or `.zip` with a remote source recorded in `_remote.repositories`. Locally installed or untracked artefacts stay in place. |
| NuGet | Versioned package folders in `~/.nuget/packages`. Restoring the project may require access to its package feeds. |
| pnpm | The `files` and `index` folders in versioned stores under `~/.local/share/pnpm/store` and `~/.pnpm-store`. |
| Bun | Package folders containing `@`, `.npm` files and `.tgz` archives under `~/.bun/install/cache`. |
| Deno | The `deps`, `gen`, `npm`, `remote`, `dl`, `wasm` and `jsr` folders inside `~/.cache/deno`. What Deno programs have stored in `location_data` stays. |
| uv | Versioned archive, wheel, source distribution, index, interpreter and environment caches in `~/.cache/uv`. Git checkouts stay in place. |
| vcpkg | ZIP files with a 40- or 64-digit hexadecimal name under `~/.cache/vcpkg/archives`. |
| Playwright and Cypress | Recognised browser and helper builds in `~/.cache/ms-playwright` and versioned Cypress installations in `~/.cache/Cypress`. |
| Puppeteer and Selenium | Versioned browser and driver installations for Linux in `~/.cache/puppeteer` and `~/.cache/selenium`. |

The checks for test browsers exclude browser profiles, cookies and browsing history. Your test suite may need to download a browser again.

#### How Docker cleanup works

Docker Desktop’s rendering caches appear separately from the build cache. For the build cache, your account has to be allowed to use Docker. SpaceClarity uses `/usr/bin/docker` or `/usr/local/bin/docker` and the socket on this computer, and asks Docker how much of its build cache it can give back. It never goes to another computer, whatever Docker’s settings say. If Docker isn’t running, doesn’t answer or has nothing to give back, there is no entry for it.

If you select and confirm the Docker build cache, Docker prunes the dangling part that wasn’t used for at least seven days. This can free less than the estimate. Docker manages its own storage. SpaceClarity never deletes Docker images, containers, volumes or credentials and never runs a system-wide prune.

### AI Models

Open **Cleanup → AI Models** after a scan. The [model checks](src/SpaceClarity/Core/catalog/models.rs) look only where the programs below keep their models. They run without loading a model, reading prompts or contacting an online service. Each model has an entry of its own.

* **ComfyUI** is looked for in your home folder, in personal folders such as Documents, in the usual project folders, at the top of each local drive, in the folders you added in Settings and in the shared folder of its own app. The folder’s name has to start with ComfyUI, and `models` and `custom_nodes` have to be in it. Each file with weights of at least 10 MiB in `models` is one entry.
* **Coqui TTS** has a folder for each voice in `~/.local/share/tts`.
* **GPT4All** keeps `.gguf` and `ggml-*.bin` files in `~/.local/share/nomic.ai/GPT4All`.
* **Hugging Face** keeps the models that Python programs download in `~/.cache/huggingface/hub`. Each `models--` folder is one entry with all its versions. Datasets and Spaces are left out. The `xet` folder beside it makes downloads quicker and has an entry of its own.
* **Jan** has a folder for each model in `~/.local/share/Jan/data` or `~/.config/Jan/data`.
* **Keras** keeps `.h5`, `.hdf5` and `.keras` files in `~/.keras/models`.
* **LM Studio** has a folder for each model in `~/.lmstudio/models` and `~/.cache/lm-studio/models`. Only the weights directly in it go, such as `.gguf` and `.safetensors` files.
* **ModelScope** has a folder for each model in `~/.cache/modelscope`.
* **Ollama** keeps the parts of its models in `~/.ollama/models` and has lists of what belongs to which model. An entry has only the parts that no other model needs. Models that share their weights, such as two names for the same model, are one entry and go together. If the lists can’t be read, SpaceClarity only shows how much space the folder uses. Ollama can also run as a service of the system, with its models in `/usr/share/ollama`. SpaceClarity shows their size, and `ollama rm` removes them.
* **OpenAI CLIP** and **Whisper** keep one `.pt` file for each model in `~/.cache/clip` and `~/.cache/whisper`.
* **PyTorch** keeps weights and the code of models in `~/.cache/torch/hub`.
* **TensorFlow Hub** has a folder for each model in `/tmp/tfhub_modules`. SpaceClarity lists them here, so they don’t go with the temporary files.

**Models on another drive.** Most of these programs have a variable for that, and SpaceClarity looks there as well: `HF_HOME`, `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_XET_CACHE`, `KERAS_HOME`, `MODELSCOPE_CACHE`, `OLLAMA_MODELS`, `TFHUB_CACHE_DIR`, `TORCH_HOME`, `TTS_HOME` and `XDG_DATA_HOME`. A variable that is only set in `~/.bashrc` is known to programs from a terminal and not to those from the applications menu. Start SpaceClarity from a terminal then.

**Back up models you trained or merged yourself.** They look like any other model. An app can download a model from Hugging Face, ModelScope, Whisper or PyTorch again when it needs it. The category starts unchecked and is excluded from weekly checks and suggested plans. Confirming cleanup permanently removes the selected models. Settings and descriptions beside single model files stay.

### Your Rules

Open [Settings → Cleanup → Your Rules](docs/10e-your-rules.png), choose **Add Folder** and select a dedicated local folder such as `/mnt/data/Exports`. Enter a file name or pattern, a minimum size in MiB and a minimum age in days. Turn on **Include Subfolders** if the rule should look further down as well. Choose **Add Rule**. To change a rule, choose **Edit Rule** beside it, adjust the fields and choose **Save Rule**. **Remove** takes the rule off the list and leaves the files alone. You can save up to 32 rules.

For example, `report-??.bak`, 25 MiB and 30 days match a file such as `report-01.bak` when it meets both limits. A question mark matches one character. An asterisk matches zero or more. The filename must contain at least one letter or digit. Matching ignores case. The minimum age is one day, counted from the last change of the file.

A rule checks the files directly in its folder. With **Include Subfolders**, it also checks those in every folder below. It passes over folders that start with a dot, folders that are synchronised with a cloud and those of browser profiles there, and never removes a folder. A folder that contains one of the blocked places below can’t have such a rule.

**What a rule finds in Desktop, Documents, Downloads, Music, Pictures or Videos goes to the Trash.** This doesn’t depend on the switch in Settings. If a file can’t go to the Trash, it stays, unless you agree to delete it. If one of these six folders is below the rule’s own one, everything that the rule finds goes to the Trash. In any other folder, the matches are deleted permanently.

These places are blocked: whole drives, the system, your home folder itself, `~/.cache`, `~/.config`, `~/.local/share`, `~/.local/state`, `~/snap`, folders that are synchronised with OneDrive, Dropbox, Nextcloud, ownCloud, MEGA, pCloud, Insync or Syncthing, network drives, links, browser profiles and folders that start with a dot.

Databases, keys, packages and the disks of virtual machines, such as `.sqlite`, `.pem`, `.deb` and `.qcow2` files, only match a pattern that names their type. So do programs and scripts that can be started. One without an ending needs its whole name: `backup` finds the program of that name, `backup*` doesn’t. The files of a browser profile, such as Bookmarks or Login Data, read-only files and names that start with a dot never match. When several rules match a file, its size is counted only once. Run **Scan My PC** again to apply changes. Expand [Your Rules](docs/03g-your-rules.png), review the pattern and path and confirm only the matches you want to remove.

### Excluded Folders

Open [Settings → Excluded Folders](docs/10f-excluded-folders.png) to name folders that SpaceClarity should leave alone. Choose **Add Folder** and select a local folder. You can exclude up to 50. **Remove** takes a folder off the list.

Cleanup, Disk Atlas and Duplicates leave these folders and everything in them out of their scans. If a location for cleanup contains an excluded folder, the rest of it is still checked. Something that can only go as a whole, such as the `node_modules` folder of a project, isn’t offered if an excluded folder is in it. On the map, an excluded folder isn’t counted. It is listed under **Scan Details** as **Excluded in Settings**, so the total can be smaller than the space in use. A folder with an excluded folder in it can’t be moved to the Trash from the map.

Leaving a folder out isn’t the same as deleting it. When you add or remove an excluded folder, [Space Rewind](INSIGHTS.md#10-space-rewind) starts again with the readings of that folder and the ones it is in, and **Compare** leaves them out if only one of the two scans has the folder. Everything beside it is compared as before. For this, `history.axn2` and saved maps contain the paths of the folders that were left out. Regrowth no longer lists places in an excluded folder.

Scan again from Home after a change. The list is kept in `settings.axn2`, and the command line follows it too. A folder that you choose yourself, as the place to search in Duplicates or after `--map`, is always read.

### Cleanup History

Open [Reports → Cleanup History](docs/09d-cleanup-history.png) beside Saved Reports. The latest 500 results are stored locally in `cleanups.axn2`, newest first. Each row shows the date and time, type of operation, bytes freed, file count, files moved to the Trash, skipped items and other actions. A cleanup that did nothing, such as one you stopped before the first file, isn’t listed. No filenames are recorded here. **Close** or **Escape** takes you back. Deleting a report does not change this list.

Removal totals use the space that the permanently removed files took up. Files in the Trash, requests to other apps and Docker estimates are excluded. A compression or link operation records its own savings. Decompression records no freed space. The lifetime cleanup total remains a separate counter. Demo history stays in memory.

### How many threads SpaceClarity uses

Reading folders is mostly waiting for the drive, so SpaceClarity reads several at once. While it works, it compares speeds about four times a second, tries a higher or lower number of threads and keeps the faster one.

| Work | Threads |
| --- | --- |
| Solid-state drive | Starts with half of the processors that are free and can use them all. |
| Hard disk | Starts with one and tries up to four. Many hard disks are fastest with one. |
| Network drive, or one Linux can’t describe | Starts with two and tries up to eight. |
| Large reports, sorting, the treemap and searches by name, type or size | Uses every processor that is free. |

Scans, the search for duplicates, hard links, compression, permanent deletion and the search by owner all follow the drive they work on in this way.

SpaceClarity never uses more than 16 threads for one task. With more than two processors, one stays free for the window. What other programs are using is left to them, but at least a quarter of the processors keep working. On battery power SpaceClarity uses up to half of the processors, and a quarter if the desktop is set to save power. The weekly check uses a quarter and gives way to anything else that needs the processors or the drive. Tasks that run at the same time share the processors, and each drive has a number of its own. There is nothing to set.

Files go to the Trash one at a time, because each can lead to a question. The results are the same with any number of threads.

## Administrator access

SpaceClarity always runs with the rights of your account. Some folders of the system can only be read or changed by an administrator. For those, SpaceClarity starts a small program of its own, `/usr/libexec/spaceclarity/administrator`, and Linux asks for the password. SpaceClarity never sees the password. The question comes from your desktop, which hands it to the service polkit.

Choose **Administrator Access** on Home to be asked in advance. Then scan again to see what is in the closed folders. Otherwise, you’re asked when you confirm something that needs these rights. You’re asked once for each time that SpaceClarity is open. If you close the question or the password is wrong, nothing changes, and SpaceClarity goes on with what your account may do.

This is all that the administrator’s program does:

* It measures and cleans the places under [System Leftovers](#system-leftovers) and [Old System Files](#old-system-files). It has its own list of them and looks at everything itself. A request for any other place is refused.
* It says what is in folders that your account can’t open, and how large that is, for Disk Atlas. It doesn’t read the files in them.
* It hands packages to the package manager of your system, and Flatpaks and Snaps for everybody to Flatpak and Snap. They install what you chose under [Installs](INSIGHTS.md#6-install-tracker) and remove what you chose under [Apps](INSIGHTS.md#uninstall-apps-and-review-their-leftovers). To install something, they may have to download other packages that it needs.
* It turns a service of the computer on or off under [Startup Items](#startup-items).
* It tells [Live Activity](INSIGHTS.md#7-live-activity) how much the programs of other accounts have written, and [Drive Health](INSIGHTS.md#3-drive-health) what a drive says about its condition.

It ends together with SpaceClarity. It never goes online, and nothing starts it by itself. The name of the action for polkit is `io.github.axonnext.SpaceClarity.administrator`.

**If no question appears,** nothing on your desktop can ask for passwords. KDE Plasma, GNOME, Cinnamon, Xfce and MATE come with a program for that. On a desktop that you put together yourself, install and start one, such as `lxpolkit` or `mate-polkit`. SpaceClarity says so if `pkexec` is missing.

## Disk Atlas and Reports

* [Disk Atlas](docs/05-space-map.png) shows how folders share the space on a drive or in a folder. Choosing a drive starts a scan. For the current one, choose **Map Drive** or **Rescan**. Hover over a coloured segment to read its name and size. Select a folder segment or row to explore it. The eight largest entries get individual colours. **Other Entries** groups the remainder, with each folder still available in the list. **Biggest Files** compares each file to the largest file in the scan and gives it the colour of the folder on the left that it is in. A grey file is in another folder, or in one without a colour of its own.
* [File Types](docs/05h-file-types.png) shows what the current folder and everything inside it consists of. Select a type to see its extensions and files, and an extension to see only its files. Each file has the colour of its type, or of its extension once a type is open. SpaceClarity goes by the extension and never opens a file for this. A saved report without its full file list counts the rest under **Files Without Recorded Names**.
* [Treemap](docs/05j-treemap.png) draws every file of the drive or folder as a block that is as large as its share of the space. Point to a block to read its path and size. Select it to see its folder’s files in the right panel. Under **View**, choose a [layout and labels](docs/05k-treemap-labels.png). Every folder is a rectangle, and the layout decides how its files and folders fill it. **Rows** puts them in rows along the longer side. **Squarified** makes blocks as square as possible, which are easier to compare. **Hilbert** and **Moore** follow a curve that keeps neighbours in the order of size together. Hilbert’s starts at the lower left and goes up, across and back down. Moore’s ends where it began. **Zoom In** goes one folder closer to the selected block, **Zoom Out** goes back a folder and **Reset Zoom** shows everything. [Categories](docs/05n-treemap-categories.png), also under **View**, draws one large box for all games, one for all videos and so on. See [which files are in which category](#the-categories-of-the-treemap). SpaceClarity saves the view, its layout and the labels in `settings.axn2`. **All Files** and **Categories** each have a layout of their own.
* [Search](docs/05i-search.png) opens with the magnifier beside **Biggest Files** and looks through the whole map. A name finds everything that contains it. With `*` or `?`, the whole name has to match, and with a `/`, the whole path is searched. The `.*` button turns on [regular expressions](https://docs.rs/regex/1.13.2/regex/#syntax). Capital letters make no difference. Narrow the results by type, by smallest and largest size, and by **Owner**, which takes an account’s name or part of it. The first search by owner asks Linux about every file that fits otherwise, so it takes longer than the next ones. A saved map can come from another computer, so it can’t be searched by owner.
* Select [Files in This Folder](docs/05b-folder-files.png) in the list or click its coloured segment. The right panel shows the files stored directly in the current folder, largest first. Files in subfolders are excluded. Select **Biggest Files** to return to the drive-wide list.
* A live map reads the folder when you select it, so the list can differ from the scan. Saved maps use only the paths recorded in the report. Opening a saved map never reads the original folder on your computer.
* **Remove files and folders from the map.** On a live map, check the box beside a file on the right, or beside a file or folder in the results of a search. The line at the bottom adds up what you chose. **Clear Selection** starts over. For a folder on the left, right-click it and choose **Move to Trash**. [Review Selection](docs/05m-review-marked.png) lists every item with its path and size and warns you if some of them belong to apps or games. **Move to Trash** then moves them one at a time. SpaceClarity first checks that each one is still as the map shows it, and skips it if not. The map is updated without a new scan. The space is free once you empty the Trash.
* **What stays where it is** has no box that you can use, and its right-click menu doesn’t offer **Move to Trash**: the system, installed programs, SpaceClarity itself, the folders at the top of the system drive, folders with one of your [Excluded Folders](#excluded-folders) in them, and the account’s own folders such as Documents. What is in Documents can go, but not the folder itself. Saved maps are read-only.
* Select **View as Text** to read the current map inside SpaceClarity. **Back to Map** returns to the chart. To revisit a completed live map later, open **Reports → Saved Reports**, select its automatically saved report and choose **Browse Saved Disk Atlas**.

### What the sizes mean

Sizes are the space that files take up on the drive. A file with holes, such as the disk of a virtual machine, can be much longer than that. So can a file that Btrfs has compressed. If a file has several names, it counts once, under the first name that the scan comes to.

A scan stays on its drive. Folders where another drive is mounted are passed over, and each of those drives has a map of its own. The parts of one Btrfs drive that are mounted in several places, such as `/` and `/home`, belong together. Snapshots aren’t counted again, because they share their files with the rest of the drive.

* [System Files](docs/05f-system-files.png) lists swap files, such as `/swapfile` or `/swap.img`. They can also appear in **Biggest Files**. Their bytes count only once.
* [Drive Usage](docs/05g-drive-usage.png) compares the space in use on the drive with the files that the map measured. **Unmapped Space** appears when Linux reports more. It can be folders that your account can’t read, files that were deleted while a program still has them open, snapshots, and what the file system needs for itself. Use **View Entries** for any recorded access failures.

### What couldn’t be read

On the system drive, there are always folders that only an administrator can open. With [administrator access](#administrator-access), they are measured as well.

The Disk Atlas banner shows the **Unreadable Entries** count. Select **View Entries** to see [the paths SpaceClarity could not measure](docs/05d-unreadable.png). You can also open [Scan Details](docs/05c-scan-details.png) and select **Unreadable Entries** or a specific cause such as **Access Denied**. Select a row to see its location, why SpaceClarity could not read it and what to try next. This list is for inspection. An unreadable entry is not a recommendation to delete anything. One unreadable folder can contain many files, so the map may understate the folder that it is in.

* **Links.** SpaceClarity records the link itself. Following it could count the same folder twice, cross into another drive or lead back to a folder above.
* **Files in the cloud.** A folder that an app mounts, such as one of Google Drive in your file manager, is a drive of its own and isn’t scanned with the others.

Live details include all recorded paths for unreadable entries, links and other coverage notes. Map reports keep the counts, the unreadable paths and reasons, and the folders that Settings left out.

### The categories of the treemap

Select a box to list its files on the right, and select it again to return to **Biggest Files**. Every file is in one category. The system, programs and games have folders of their own, and everything in there belongs to them, also a video or a picture. Anywhere else, the type of the file decides.

| Category | What it has |
| --- | --- |
| Games | Files in the folders of launchers and games, such as `steamapps`, `Games`, `.minecraft` and `PrismLauncher`. Elsewhere, files of the types that games use. In the folder of another program, only those of 64 MiB or more, because browsers and many apps have smaller ones |
| Videos, Photos, Music, Documents | Files of these types in all other folders |
| Apps | `/opt`, `/usr/local`, Flatpak and Snap apps, the folders of services such as Docker and databases, folders whose names start with a dot in your home folder, and programs and packages in all other folders |
| System | `/usr`, `/etc`, `/boot`, `/var` and the other folders of the system, and swap files |
| Other | Archives, disk images, source code, data and everything else, and what is in the Trash |

The percentage is the share of everything on the map. With a folder open, it is the share of that folder. A saved report without its full file list counts the rest under **Files Without Recorded Names**.

## Explore the Insights tools

Select **Insights** to switch between the eleven tools. To see them with fictional history, start `spaceclarity --demo` and run a scan. [Using Insights](INSIGHTS.md) describes each of them.

| Tab | What it does |
|---|---|
| [Apps](INSIGHTS.md#1-application-storage-footprint) | Explore application and Steam game folders, [inspect skipped entries](docs/17b-skipped-entries.png) and [uninstall one app or several](docs/17b-apps-marked.png). |
| [Compare](INSIGHTS.md#2-compare) | Choose two scans of the same drive or folder and see what grew and what shrank, [folder by folder](docs/21b-compare-folder.png). |
| [Drive Health](INSIGHTS.md#3-drive-health) | Check the SMART status, temperature, errors and endurance of your SSDs and [hard disks](docs/17e-hard-disk.png), and how much each has written. |
| [Duplicates](INSIGHTS.md#4-duplicates) | Find files and folders with the same contents. Move copies to the Trash or replace them with [hard links](docs/20c-hard-links.png) or [symbolic links](docs/20d-symbolic-links.png). |
| [Forecast](INSIGHTS.md#5-storage-forecast) | Compare 7, 30 and 90-day growth rates, uncertainty and estimated time to capacity. |
| [Installs](INSIGHTS.md#6-install-tracker) | Choose a package or an installer and click Start Tracking. The comparison appears automatically afterwards. [Review a partial comparison](docs/18d-tracker-details.png). |
| [Live Activity](INSIGHTS.md#7-live-activity) | Compare what processes write with independent measurements of folders and the drive. [Inspect missing readings](docs/19b-monitor-details.png). |
| [Make Room](INSIGHTS.md#8-make-room) | Set a storage goal and reserve, protect categories and prepare a selection for review, or [compress games and programs](docs/13b-compress.png) on a Btrfs drive. |
| [Regrowth](INSIGHTS.md#9-regrowth) | Check how much data reappeared in each location after cleanup. |
| [Rewind](INSIGHTS.md#10-space-rewind) | Play back measured drive readings and inspect changes by location. |
| [Simulator](INSIGHTS.md#11-storage-simulator) | Preview changes across local drives, including transfers and installation space, or [compare what storage costs](docs/14b-storage-costs.png). |

![Space Rewind with demonstration readings](docs/12-space-rewind.png)

### Compare two scans

[Insights → Compare](INSIGHTS.md#2-compare) puts two reports of the same drive or folder beside each other.

**If a scan couldn’t read everything.** On the system drive there are nearly always folders that only an administrator can open. If one scan could read such a folder and the other couldn’t, for example because only one had [administrator access](#administrator-access), it would look new or deleted. Compare leaves it out. The folders above it count with everything else that is known about them and are marked **Partial**. A folder that only one scan has counts as new or deleted, unless the other scan may have missed it. A folder that was among your [Excluded Folders](#excluded-folders) for only one of the scans is left out as well. The page then says **Partial data. Uncertain paths are excluded.**

Maps from SpaceClarity for Windows can be opened and compared with each other too. A few early versions recorded the number of unreadable entries, but not where they were. With one of those, folders that only one scan has are left out, and some of the changes that are listed may come from folders that couldn’t be read.

Rewind and the growth readings go by the local history and not by reports. They leave out any folder that had something unreadable in it when it was mapped.

[`--compare`](#reports-and-other-switches) prints the changes on the command line. It leaves out every folder that isn’t known for certain in both reports.

## Read reports

**Manage reports.** Open [Reports → Saved Reports](docs/09c-saved-reports.png) to see the total and each file’s size. Choose **Delete Report** for one file, or mark several and choose **Delete Selected Reports**. **Select All** marks every report that has a check box. Check the names, count and size before confirming. Deletion is permanent. SpaceClarity checks again that each file is the one on the list. A changed file is left in place. You can remove a damaged or oversized generated report without opening it. Custom documents, preferences and history are excluded.

**Automatic reports.** The app saves complete cleanup scans and a summary of each live drive map. Disk Atlas includes folder totals and up to 1,000 of the largest files. A saved summary only shows recorded paths. To keep the entire file index, choose **Save Report** while the live map is open. A manual save or a report from the command line falls back to a summary if the full report would exceed 512 MiB. If the folder totals alone exceed the limit, the save fails. Existing files larger than 512 MiB cannot be opened here.

**Limit automatic saves.** In **Settings → Automatic Reports**, choose a maximum of 1 to 500 reports. The default is 50. Automatic saving pauses when the next report would exceed this count or 1 GiB in total. Only automatic reports with the `Auto-` prefix count towards these limits. Existing reports are never deleted to make space. Remove old automatic reports to resume or use **Save Report** to keep a manual copy. At 1 GiB of total report storage, the Reports page also prompts you to review your files.

The [Report Saved popup](docs/05e-report-saved.png) shows where SpaceClarity saved your scan or map. Choose **Close** or press **Escape** to return to the same screen. The report stays on the drive.

1. In [Reports](docs/09-scan-reports.png), select **Open Report** and choose a file. To try the bundled report, run `spaceclarity --sample-report`. Use **Saved Reports** for your own saved scans and maps.
2. **View Reports** opens with **Plain Text** selected. SpaceClarity displays the contents without markup. Scroll through it, select a passage, or use **Copy Text** to copy the text. For long documents, use the page controls to move between pages and **Copy Page** to copy only the current page.
3. Choose **Document** for a formatted view. Search **Cleanup Candidates** for cleanup findings. For a drive map, use **Folders** or **Largest Files**. The viewer shows tabs and totals only for the data in the report. The bundled example includes both kinds of data. Select a row to see and copy its full path.
4. Choose **Close Report** when you’re finished. For [settings, history and other documents](docs/09b-document.png), choose **Close**. Reading settings does not apply them. The original file stays intact.

![View Reports showing the bundled scan in Plain Text](docs/sample-report.png)

### Read the drive measurements

Open a **Disk Atlas** report under **Reports → Saved Reports**. A **Scan My PC** report contains cleanup findings only.

* **Folders** shows the size and file count of each mapped folder, including its subfolders. Look at the top-level folder for the total. Adding the rows together would count some files more than once.
* **Largest Files** lists measured files by size, largest first. Use **Search Report** to find a filename or part of its path. Large files can be essential to the system or your apps. Their presence here does not make them cleanup candidates.
* In a report table, **Drive Mapped** shows the combined size of the measured files. Select the card or focus it and press **Enter** or **Space** to open the saved map. In **Plain Text** or **Document**, choose **Browse Saved Disk Atlas**. This works in the main window and in a separate **View Reports** window. The map uses the readings in the report, even if the original files have changed. A large saved map takes a moment to prepare. **Loading…** appears while it does, and **Cancel** keeps the current view.

**Drive Mapped** can differ from the used space that Linux shows. [What the sizes mean](#what-the-sizes-mean) has the reasons.

**Open a report in a separate window.** `spaceclarity FILE.axn2` opens **View Reports** beside the main window. Opening a saved document cannot authorise cleanup or start a scan. SpaceClarity can open AXON Next documents larger than 64 MiB. Available memory can limit very large documents. Saved maps and reports from SpaceClarity for Windows can be opened as well.

### Save an optional copy

You can read the entire document in SpaceClarity without saving a copy. Once a report opens, **View Reports** offers two ways to save a copy.

* **Save Report** creates another `.axn2` copy of the open scan report. The original stays intact. The `created` field records the instant of the scan. Saving a copy changes the time in the filename only.
* **Save Text Copy** writes a readable `.txt` copy of the open document for use outside SpaceClarity. Check for private paths and account details before sharing either format.

SpaceClarity saves copies in the [account data folder](#storage-and-privacy).

### Report filenames

Automatic saves use `Auto-Cleanup-Scan-` for **Scan My PC** and `Auto-Disk-Atlas-` for **Disk Atlas**. Saving a copy of a report containing both kinds of data, such as the bundled example, uses `Combined-Scan-`. These examples show a scan taken on 7 January 2027 at 2:30 p.m. local time, with a UTC offset of −07:00.

| Report | Example filename |
| --- | --- |
| Cleanup scan | `Auto-Cleanup-Scan-12-Findings-2027-01-07_14-30-00-0700.axn2` |
| Disk Atlas | `Auto-Disk-Atlas-System-82543-Files-2027-01-07_14-30-00-0700.axn2` |
| Combined report copy | `Combined-Scan-System-12-Findings-82543-Files-2027-01-07_14-30-00-0700.axn2` |

**Findings** counts the entries saved in the report. A single finding can cover many files. The live list of items in the Trash stays out of the report. **Files** counts mapped files. Map names say `System` for the system drive, `Drive` for another one and `Folder` for a folder. The generated name omits personal folder and account names.

Automatic saves use the scan time. **Save Report** and **Save Text Copy** use the local time you save the copy, including milliseconds. For example, `Cleanup-Scan-12-Findings-2027-01-07_14-35-04.123-0700.axn2` is a later copy of a scan with 12 findings. If a name is already taken, SpaceClarity adds a number. The [command line](#command-line) accepts a filename you supply.

Text copies of reports use the same pattern with `.txt`. Text copies of other AXON Next documents show the number of rows displayed in the viewer. For example, `AXON-Document-12-Rows-2027-01-07_14-35-04.123-0700.txt` contains 12 displayed rows. A count of one uses `1-Finding`, `1-File` or `1-Row`.

**Saved Reports** orders reports by time, taking the recorded UTC offset into account. You can open a custom filename with **Open Report**.

### Storage and privacy

SpaceClarity uses [serde_axon 1.2.0](https://crates.io/crates/serde_axon/1.2.0) from crates.io for settings and scan reports. `Cargo.lock` pins the package and registry checksum.

Each account has two folders. SpaceClarity makes them when it first needs them, with access only for that account, and never uses a folder that belongs to somebody else.

| File or folder | What it is |
| --- | --- |
| `~/.config/spaceclarity/settings.axn2` | Your settings. SpaceClarity writes it when it first starts. |
| `~/.local/share/spaceclarity/history.axn2` | Readings of drives and folders for Rewind, Forecast, Regrowth and Drive Health |
| `~/.local/share/spaceclarity/cleanups.axn2` | The cleanup history |
| `~/.local/share/spaceclarity/installations.axn2` | The comparisons from **Installs** |
| `~/.local/share/spaceclarity/turned-off.axn2` | What you turned off under **System**, so that it can be turned on again |
| `~/.local/share/spaceclarity/*.axn2`, `*.txt`, `*.png` | Reports, text copies and result cards |
| `~/.local/share/spaceclarity/crash.log` | What went wrong, if SpaceClarity had to stop because of an error |

If your system sets `XDG_CONFIG_HOME` or `XDG_DATA_HOME`, the folders are there instead. The **Report Saved** popup, and any message about a problem with the folder, show the full path. Empty files such as `.spaceclarity-lock` see to it that two windows never write at the same time.

If you see a session-only warning, changes last until you exit. SpaceClarity asks for confirmation before replacing a settings file it couldn’t read. Opening a report in a window of its own or starting a demo doesn’t create a settings file.

SpaceClarity never goes online. It contains no client for updates, no telemetry and no online service.

Scan reports have a specific document type and schema. You can also read [settings and history](docs/09b-document.png) in **View Reports**. Choose **Close** to leave that view. **Saved Reports** excludes the bundled document and the files with SpaceClarity’s own state. **Open Report** can read a report from another location without changing the original.

Demo preferences stay in memory. Reports and history can include personal folder names and paths. Review them before sharing or share just the result card.

## Right-click menu and startup items

**System** has two lists of what programs add to your desktop, with a switch beside every item. A switch works at once. Nothing is deleted or uninstalled, so you can turn everything on again. **Refresh** reads a list anew, for example after you’ve installed a program.

### Right-click menu

[Right-Click Menu](docs/22-right-click-menu.png) lists what programs and people have added to the menu that opens when you right-click in the file manager, sorted by file manager. SpaceClarity knows Caja, Dolphin, GNOME Files, Nemo and Thunar, and shows those that are installed. Under the name of an entry are the places where it appears: **All Files**, **Certain File Types** with a list of them, **Folders** and **Empty Space in a Folder**. Beside it is what it is: an **Action**, a **Script** or an **Extension**. What the file manager itself has in its menu, such as **Open** or **Copy**, isn’t listed.

The list beside the search field starts with **Everywhere**. Choose a place there to see only the entries that it has, or **Turned Off** for everything that is off. The search finds entries by their name and file manager, or by a file type if you begin with a dot. **File Not Found** means that the program is gone and only its entry is still there.

**What a switch does.** SpaceClarity uses the way that each file manager has for leaving something out, so the settings of the file manager show the same. It all applies to your account only.

| File manager | What is listed | Where it is turned off |
| --- | --- | --- |
| Dolphin | Actions and extensions | `~/.config/kservicemenurc`, like in Dolphin’s own settings under **Context Menu** |
| Nemo | Actions, scripts and extensions | The lists of Nemo’s plugins in the settings of the desktop, `org.nemo.plugins` |
| Caja | Scripts and extensions | The list in the settings of the desktop, `org.mate.caja.extensions`. A script loses the permission to run. |
| GNOME Files | Scripts and your own Python extensions | A script loses the permission to run. The name of an extension gets `.off` at its end. |
| Thunar | Custom actions | Thunar has no switch for these. SpaceClarity takes the action out of `~/.config/Thunar/uca.xml`, keeps it in its own folder and puts it back when you turn it on. |

Extensions that are installed for everyone in GNOME Files can’t be turned off for one account, so they aren’t listed.

Most changes show the next time you open the menu. The file manager reads some of them only when it starts, and a line at the bottom says so. **Restart the File Manager** closes the open folder windows and does that.

### Startup items

[Startup Items](docs/22b-startup-items.png) lists what starts by itself. A change counts from the next time you sign in. What is running now keeps running.

| Part of the list | What is in it | What turning it off does |
| --- | --- | --- |
| Programs | Programs that open when you sign in, from `~/.config/autostart` and `/etc/xdg/autostart` | Writes `Hidden=true` into the entry. For a program that starts for everyone, your account gets a copy of the entry with that line. |
| Services of your account | Services that run in the background while you’re signed in | The same as `systemctl --user disable`. One that is on for every account is masked for yours. |
| Services of the computer | Services that run in the background for everyone | The same as `systemctl disable`. The service then only starts if something needs it. Linux asks for an [administrator’s password](#administrator-access). |

Each row shows the name and the command. **All Users** means that it starts for every account on the computer. **File Not Found** means that its program is gone, so nothing starts.

Parts of the desktop and services that the system needs to start, to go online or to ask for a password aren’t listed. On a system without systemd, only the programs are.

If you don’t know what an item is for, look it up first. A backup, a printer or the helper of a graphics card may have to start with the computer. If something doesn’t work any more, turn the item on again.

## Settings and background checks

[Settings](docs/10-settings.png) includes [Project Folders](#which-projects-are-scanned), [Your Rules](#your-rules), [Excluded Folders](#excluded-folders), where downloads and leftover app folders go, appearance, language, the system tray and reminders. The language list starts with **System (Auto)**, **English** and **Français (Canada)**.

Under **Application → Language**, the default **System (Auto)** follows the language of your desktop. French (Canada) (`fr_CA`) selects **Français (Canada)**. English (Canada) (`en_CA`) selects **English**. SpaceClarity also supports German, Spanish, Brazilian Portuguese, Vietnamese, Turkish, Russian, Japanese, Simplified Chinese and Korean. German, Spanish, Japanese, Korean and Turkish cover every region where they are spoken, so Spanish (Mexico) (`es_MX`) selects **Español**. SpaceClarity looks for the specific language and region, then the base language, then English. With the files supplied, French (France) (`fr_FR`) therefore uses English. A language you choose manually overrides the automatic selection, also for reports in a window of their own.

Under **Application → Appearance**, choose **Light** (the default) or **Dark**. The app changes immediately and saves your choice in `settings.axn2`. Changing the colours or the language of your desktop leaves it unchanged.

**What is off at first?** The system tray, starting at sign-in, the cleanup of read-only caches, the notification for low space and the weekly check. **Below** and **Check Every** start at 10 GiB and 30 minutes. You can change either value at any time. Changing them alone turns nothing on. **Pause Reminders for One Day** becomes available when either check is on. Turning on either check also turns on the tray.

**Keep SpaceClarity in the System Tray** lets it run when you close its window. Its icon has a menu with **Open SpaceClarity** and **Quit**. GNOME has no system tray without an extension such as AppIndicator. SpaceClarity says so, keeps running without an icon, and shows its window again when you open it. Ubuntu has the extension installed.

**Start When I Sign In** opens SpaceClarity in the tray with the option `--background`. It puts `io.github.axonnext.SpaceClarity.desktop` into `~/.config/autostart`. If you turn that entry off somewhere else, the switch in Settings shows it. A file of this name that isn’t SpaceClarity’s own stays as it is.

* **Low space** checks the system drive every 30 or 60 minutes at a threshold of 1 to 500 GiB.
* **Weekly cache review** waits until nobody has used the computer for five minutes, and until a laptop is plugged in. It stops if somebody comes back, if the plug is pulled or after 30 minutes. After several attempts that took too long, it waits longer before the next one. A review that could not check every location counts as a failed attempt rather than as nothing found, so the week stays due. It can remind you when it finds at least 1 GiB.
* Both checks share a limit of one reminder in 24 hours. The tray menu can pause reminders for a day. Opening a notification starts a fresh review. Background checks never clean anything and never ask for a password.

When periodic readings and low-space reminders are both on, a sufficiently reliable recent trend can also warn when the system drive is projected to reach the threshold within a week. This shares the existing daily reminder limit. History settings are under **Insights → Rewind → History**.

Drive history is saved in the background, one change at a time and in the order the changes were made, so a slow drive never holds up the window. A new history setting shows straight away. If it can’t be saved, the previous setting returns with the reason. When you exit, SpaceClarity waits for waiting history changes to be saved.

### Edit or add a language

Open [How to Translate SpaceClarity](Languages/SpaceClarity-Translation-Guide.html) to try a short Dutch translation, check your progress and learn how to create your own language file.

The eleven supplied language files are in `/usr/share/spaceclarity/Languages`: [English](Languages/en.axn2), [Canadian French](Languages/fr-CA.axn2), [German](Languages/de.axn2), [Spanish](Languages/es.axn2), [Brazilian Portuguese](Languages/pt-BR.axn2), [Vietnamese](Languages/vi.axn2), [Turkish](Languages/tr.axn2), [Russian](Languages/ru.axn2), [Japanese](Languages/ja.axn2), [Simplified Chinese](Languages/zh-CN.axn2) and [Korean](Languages/ko.axn2). That folder belongs to the system, so changing a file there needs an administrator, and an update replaces the supplied files. Edit a working copy first and keep it as a backup.

1. To change a translation, open its file in a UTF-8 text editor. To add a language, copy `en.axn2` to a new file in the same folder. For Dutch, use `nl.axn2`, set `code` to `"nl"` and set `name` to `"Nederlands"`. You can add your name under `translator`.
2. Keep `axondoc{` at the start, preserve the section and entry names and edit the text in quotation marks. Keep every `{}` placeholder where its value belongs. In `common.item_number`, for instance, `"Item {}"` could become `"Onderdeel {}"`.
3. If a translation should be identical to the English text, list its full key in `language.same_as_english`. See [fr-CA.axn2](Languages/fr-CA.axn2) for examples such as `"common.total"`. Leave English text that still needs translating off this list.
4. Save as UTF-8. Exit the app completely, including its tray icon, and close any report windows. Reopen SpaceClarity, choose the language and select the progress line under **Settings → Application → Language**. **Translation Details** lists problems by key so you can find the relevant section in your editor.

SpaceClarity checks the files directly inside `Languages` when it starts. A file can be up to 1 MiB. The eleven supplied files each contain 1,215 entries. A larger file is skipped without being read in full and listed in **Translation Details**, and every other language loads as usual. The filename must match the language code. Use one file per code. For example, `fr_CA.axn2` and `fr-CA.axn2` conflict. If the language you selected becomes unavailable, SpaceClarity uses English and retains your saved choice. Restore the file and restart to use it again.

The progress total comes from the English entries built into this version. Missing or blank text, invalid values, incorrect placeholders and unmarked copies of English do not count towards completion. Extra keys cannot raise the percentage. For an unusable entry, SpaceClarity tries the local English text and then its built-in English copy. A complete translation still needs a human review for meaning and fit.

## Command line

`spaceclarity --help` prints a summary.

### Preview and clean

The first command uses fictional data. The second checks the live account. The third shows a fresh list and asks for confirmation.

```sh
spaceclarity --clean --preview --demo --category projects
spaceclarity --clean --preview --category temporary
spaceclarity --clean --apply --category temporary
```

Choose one category. The routine names are `safe`, `temporary`, `applications`, `browsers`, `shaders` and `crashes`. The default preview is `safe`, which is all of the others together. For `projects`, `developers`, `models` and `rules`, use an interactive terminal and check every path. `--dry-run` is another spelling for `--preview`. No command accepts a report or an arbitrary file path as permission to remove files.

**Apply permanently deletes files.** Type the displayed `DELETE` phrase and file count to confirm. Matches of your rules in a personal folder go to the Trash and are marked in the list. If nothing else is selected, the phrase is `TRASH` and the file count. Anything else cancels. For a routine category only, adding `--yes` to an explicit `--apply --category NAME` runs without a question. A previous preview never grants permission. Every run scans again, rechecks the settings and verifies the selected files before removal.

The command line leaves out programs that are running, read-only files, Docker, the Trash, uninstalling, links for duplicates and everything that needs an administrator. Use the desktop app for those and to select individual locations. An incomplete scan stops the cleanup. If only a folder from Settings couldn’t be checked, the command says so and goes on with the rest.

### Reports and other switches

`--scan-report` checks the same places as **Scan My PC**, including Developer Caches, the default project folders and the folders from Settings. The `--map` option changes only the Disk Atlas portion of the report. If a saved folder can’t be searched, the command says so and saves the report without it. The command never deletes anything.

Use `--scan-report NAME [--map DIRECTORY] [--demo]` with a new `.axn2` or `.txt` output name. The command saves cleanup findings and maps the system drive by default. It saves a report only when it could check every cleanup location. If it could not find the locations, could not check some of them or was stopped, it saves nothing and exits with an error, so a missing location is never recorded as empty. With `--demo`, both the findings and the map are fictional. For `--export-text`, give the path to an existing AXON Next document and a new `.txt` output name.

Reports always go into the [account data folder](#storage-and-privacy), even if the command runs from elsewhere. A full output path has to point there. SpaceClarity rejects other output folders, reserved document names and existing files.

| Command | Result |
| --- | --- |
| `spaceclarity --demo` | Run a fictional desktop session. |
| `spaceclarity --sample-report` | Open the bundled scan in a separate **View Reports** window. |
| `spaceclarity --open-report report.axn2` or `spaceclarity report.axn2` | Read a scan report or another supported AXON Next document. |
| `spaceclarity --background` | Start in the tray if Settings allows it. |
| `spaceclarity --startup-items` | Open the desktop app with **System → Startup Items**. |
| `spaceclarity --scan-report review.axn2` | Save cleanup findings and a map of the system drive in one report. |
| `spaceclarity --scan-report review.txt` | Save cleanup findings and the system drive map as plain text. |
| `spaceclarity --export-text report.axn2 report.txt` | Create a readable copy without changing the source document. |
| `spaceclarity --scan-report mapped.axn2 --map ~/Projects` | Map the specified drive or folder in place of the system drive. If it can’t be opened, the command reports an error. |
| `spaceclarity --scan-report example.axn2 --demo` | Export fictional cleanup findings and a fictional drive map. |
| `spaceclarity --compare baseline.axn2 current.axn2` | Print signed differences in bytes. |
| `spaceclarity --shots DIRECTORY` | Draw the demo screens and the receipt as PNG files, without a display. |
| `spaceclarity --export-icon spaceclarity.png` | Write the icon as a PNG file. Existing files are never replaced. |
| `spaceclarity --help` or `spaceclarity --version` | Print usage or version information. |

A command ends with the exit code 0 if it did all of its work, and with 1 otherwise. After a cleanup, 1 can also mean that some files were skipped or that the result couldn’t be saved.

## Verification

The [workflow](.github/workflows/linux.yml) for GitHub checks the format and the code, runs the tests, builds both packages, installs the one for Ubuntu and tries it: the app opens its window, cleans a folder, gets the rights of an administrator and uninstalls itself. Consult the [workflow runs](https://github.com/axonnext/SCLinux/actions/workflows/linux.yml) for the result of a specific commit.

The [Linux checks](docs/LINUX-VERIFICATION.md) say which distributions and desktops SpaceClarity was tried on and how, and what hasn’t been tried.

## Credits

The **About** screen displays the **Made with Slint** credit using the official `AboutSlint` widget. SpaceClarity’s interface uses [Slint 1.19.1](https://slint.dev/). The cleanup workflow draws on [Roomy by krezio](https://github.com/krezio/roomy). The [third-party notices](ThirdParty.txt) have the licences of both and of everything else that SpaceClarity contains.
