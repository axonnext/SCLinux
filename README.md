<h1 align="center">
  <img src="assets/spaceclarity-wordmark.svg" alt="SpaceClarity" width="448">
</h1>

<div align="center">

[![version 0.50.7](https://img.shields.io/badge/version-0.50.7-4c6ef5)](CHANGELOG.md)
[![Linux x64](https://img.shields.io/badge/Linux-x64-3776ab)](docs/LINUX-VERIFICATION.md)
[![Rust 1.96 or newer](https://img.shields.io/badge/Rust-1.96%2B-dea584)](#build-from-source)
[![serde_axon 1.2.0](https://img.shields.io/badge/serde__axon-1.2.0-dea584)](https://crates.io/crates/serde_axon/1.2.0)
[![licence GPL-3.0-only](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](LICENSE)

This is SpaceClarity for Linux. [SpaceClarity for Windows](https://github.com/axonnext/SpaceClarity) has its own repository.

</div>

Last week you had plenty of room on your drive. Today there’s barely enough space for an update. You open your file manager and find that your largest folder is still the one holding years of photographs. It was just as large last week. So where did the space go?

Sorting folders by size tells you which ones take up the most room today. To find out what changed, you need an earlier measurement of the same drive. A game update might have added several gigabytes overnight, or a browser cache might have been growing a little every day. Either could go unnoticed for weeks in a list sorted by size.

[Roomy](https://github.com/krezio/roomy), a disk cleanup utility by krezio, inspired some of SpaceClarity’s features. SpaceClarity was written independently in Rust. You can compare saved scans, see which folders grew and check how much of the space you recovered is still free a week later.

Sometimes the best answer is to leave the files alone. If you need room for a game, you might decide to move an older one to another drive. SpaceClarity lets you work out how much room that would leave on both drives before you move anything. If you do choose to clean up, you can review the proposed action for each item before confirming.

## About the project

SpaceClarity is a free, open-source disk space analyser and cleanup utility for 64-bit Linux. Its desktop interface is built with [Slint](https://slint.dev/). Settings, scan reports and editable translations use [AXON Next](https://github.com/axonnext/AXONNext).

There is a package for Ubuntu, Linux Mint and Debian, and one for Fedora and openSUSE. See [Install on Linux](#install-on-linux). SpaceClarity runs on X11 and on Wayland.

## Where the space went

Disk Atlas shows how a drive’s contents are divided among folders. You can follow a large folder down to its subfolders or inspect the files stored directly inside it. [Compare](docs/21-compare.png) puts two scans of the same drive side by side and shows which folders grew, which shrank and which are new.

[![Disk Atlas showing a 224.1 GiB drive map, folder sizes and the largest files in a demo session](docs/05-space-map.png)](docs/05-space-map.png)

*Disk Atlas with fictional data. [Browse all 78 screenshots](docs/SCREENSHOTS.md).*

The same scan has two more views. **File Types** shows how much of a folder is videos, pictures or game files, and **Treemap** draws every file as a block, so the largest ones stand out wherever they are. Its **Categories** are large boxes for games, videos, photos, apps, the system itself and whatever else fills the drive.

| File Types | Treemap |
| --- | --- |
| [![File Types with a coloured ring, the size of each type and the biggest files](docs/05h-file-types.png)](docs/05h-file-types.png) | [![Treemap with every file on the drive as a shaded block in the colour of its type](docs/05j-treemap.png)](docs/05j-treemap.png) |

[![Treemap with one large box each for apps, the system itself, videos, games, photos, music, documents and everything else, with their sizes and shares of the drive.](docs/05n-treemap-categories.png)](docs/05n-treemap-categories.png)

## How much space do you need?

Suppose you have 14 GiB free and want to install a 15 GiB game while keeping 2 GiB in reserve. **Make Room** works out that you need another 3 GiB. Protect the categories you want to keep, then choose **Suggest a Plan**. You can change the selection before you review it.

If you’d rather not delete anything and your drive uses Btrfs, choose **Compress**. SpaceClarity finds games and programs that Linux can store in less space, and shows about how much each folder would free. Their files stay in place and open as before. **Duplicates** finds files and folders that you have more than once.

| Plan a cleanup | See what changed |
| --- | --- |
| [![Make Room suggesting how to free another 3 GiB](docs/13-make-room.png)](docs/13-make-room.png) | [![Space Rewind showing a 30-day decline in free space and changes by folder](docs/12-space-rewind.png)](docs/12-space-rewind.png) |
| **Make Room** works backwards from your goal. | **Rewind** shows when space disappeared and which folders grew. |

| Compress games and programs | Find what you have twice |
| --- | --- |
| [![Compress showing how much space each folder would free with the chosen method](docs/13b-compress.png)](docs/13b-compress.png) | [![Duplicate files in groups, with a checkbox for each copy that can go](docs/20-duplicate-files.png)](docs/20-duplicate-files.png) |
| Choose between three methods. **Decompress** undoes it. | One copy of each file and folder always stays. |

## Explore a drive or review a cleanup

* **Disk Atlas** maps a drive, ranks the largest files and lists anything the scan couldn’t read. [Search](docs/05i-search.png) finds files and folders by name, type, owner and size. Check the ones you no longer need and [move them to the Trash](docs/05l-disk-atlas-marked.png) straight from the map. [Drive Usage](docs/05g-drive-usage.png) explains why the file sizes you see can differ from the space that Linux reports as used.
* **Scan My PC** checks 16 categories in two columns of eight. It looks in specific locations such as caches, temporary folders, Downloads and the Trash. Expand a category to inspect individual items. Scanning alone never deletes files.
* **Excluded Folders** in [Settings](docs/10f-excluded-folders.png) names up to 50 folders that Cleanup, Disk Atlas and Duplicates leave alone.
* **Review Cleanup** lists what will be permanently deleted, sent to the Trash or handed over to another application. After cleanup, [View Skipped Items](docs/07b-skipped-items.png) explains what stayed behind and why.

> [!IMPORTANT]
> **Trash** starts unchecked. Expand the list and select only what you want to delete permanently. New items stay unchecked when the list refreshes. Stopping cleanup cannot undo actions already completed.

| Choose individual items | Review the proposed actions |
| --- | --- |
| [![Expanded Trash with a checkbox for each item](docs/03b-trash.png)](docs/03b-trash.png) | [![Confirmation showing paths, sizes and cleanup actions in a simulated session](docs/04b-confirm.png)](docs/04b-confirm.png) |

## Clean up the system itself

Updates leave things behind. [Old System Files](docs/03h-old-system-files.png) lists old logs, kernels that are no longer used, Flatpak runtimes that no app needs and earlier versions of Snap apps. The kernel that runs now and the newest other one always stay. [System Leftovers](docs/03c-system-leftovers.png) has downloaded packages, crash dumps and old temporary files of the system. Nothing in either category is checked for you.

These belong to the system, so Linux asks for an administrator’s password before they are cleaned. SpaceClarity itself keeps running as you. A small program of its own gets those rights, and only for the places it knows. **Administrator Access** on Home asks for the password in advance, so a scan can also measure folders that only an administrator can open. See [what the administrator’s program does](REFERENCE.md#administrator-access).

## Clean up after a build

A small Rust project can leave gigabytes of compiled files behind. Expand [Project Build Files](docs/03d-project-build-files.png) to see which builds nobody has touched for seven days. SpaceClarity knows what 31 tools leave in a project, from Rust, Node.js, Python, .NET, CMake, Gradle and Flutter to Unity, Unreal Engine and Visual Studio. Your programs stay, and the next build makes everything else again. Installed packages, such as `node_modules`, are included if the project has a lockfile. Install them again before you use the project. A folder with files that Git keeps versions of is never offered.

The search covers the folders `Projects`, `source`, `src`, `repos`, `dev`, `code` and `git` in your home folder. You can add up to 16 local folders under [Settings → Cleanup → Project Folders](docs/10d-project-folders.png).

[Developer Caches](docs/03e-developer-caches.png) lists files kept by package managers, compilers and editors. These include Maven, pnpm, Bun, Deno, uv, vcpkg, NuGet packages and browsers installed for testing. If your account can use Docker, SpaceClarity can also ask it to prune old dangling build cache. Close your development tools and check the paths before you select anything. Both categories start unchecked. Cleanup permanently deletes the files you approve, so the next build may take longer or need an internet connection. See [which files qualify](REFERENCE.md#project-build-files-and-developer-caches).

## Review local models and your own rules

[AI Models](docs/03f-ai-models.png) lists the models of 13 programs with their sizes, without using an online service: ComfyUI, Coqui TTS, GPT4All, Hugging Face, Jan, Keras, LM Studio, ModelScope, Ollama, OpenAI CLIP, PyTorch, TensorFlow Hub and Whisper. It also looks where you told these programs to keep their models, such as on another drive. Back up models you trained yourself before clearing them. [Where the models are](REFERENCE.md#ai-models).

In [Settings → Cleanup → Your Rules](docs/10e-your-rules.png), choose a local folder, a filename pattern such as `*.bak`, a minimum size in MiB and an age of at least one day. You can save up to 32 rules. Each applies to the files directly inside its folder, or also to those in the folders below if you turn on **Include Subfolders**. Run a new scan and expand [Your Rules](docs/03g-your-rules.png) to review the matches. What a rule finds in Desktop, Documents, Downloads, Music, Pictures or Videos goes to the Trash. In other folders, it is deleted permanently. Both categories start unchecked.

## Preview cleanup in a terminal

Try these previews. The first uses fictional data. The second checks your saved rules. Neither removes files.

```sh
spaceclarity --clean --preview --category projects --demo
spaceclarity --clean --preview --category rules
```

To act on a category, use `--clean --apply --category NAME`. SpaceClarity scans again, displays the proposed cleanup and normally asks for confirmation. **Project Build Files**, **Developer Caches**, **AI Models** and **Your Rules** always require an interactive confirmation. See [Command-line reference](REFERENCE.md#command-line) for the available categories and limits.

[Reports → Cleanup History](docs/09d-cleanup-history.png) lists the last 500 cleanups, including command-line runs. Files sent to the Trash and requests handed to other applications do not count towards space freed.

## Follow changes over time

The eleven [Insights tools](INSIGHTS.md) use scan results, recorded drive readings and the scenarios you enter.

| Question | Open in Insights |
| --- | --- |
| Which folders belong to an application or Steam game? | [Apps](docs/17-app-footprint.png) |
| What changed between two scans? | [Compare](docs/21-compare.png) |
| Is this drive still healthy, and how much has it written? | [Drive Health](docs/17c-drive-health.png) |
| Which files and folders do I have more than once? | [Duplicates](docs/20-duplicate-files.png) |
| When might this drive run out of space? | [Forecast](docs/16-forecast.png) |
| What changed while something was being installed? | [Installs](docs/18-installation-tracker.png) |
| Which processes are writing data right now? | [Live Activity](docs/19-live-monitor.png) |
| How much do I need to clear for an installation? | [Make Room](docs/13-make-room.png) |
| How much of the space I cleared has filled up again? | [Regrowth](docs/15-regrowth.png) |
| When did the drive start filling up? | [Rewind](docs/12-space-rewind.png) |
| Would moving files to another drive leave enough room on both? | [Simulator](docs/14-simulator.png) |
| What does it cost to keep files I rarely use? | [Simulator → Costs](docs/14b-storage-costs.png) |

After two Disk Atlas maps of the same drive, open [Rewind → What Changed?](docs/12b-rewind-folders.png) to see which subfolders grew.

Drive Health shows the SMART status of each drive, its temperature, errors and power-on time. For an SSD, it adds the endurance and an estimate of how long that will last. For a [hard disk](docs/17e-hard-disk.png), it adds the sectors that were replaced or can’t be read. The type of the drive that the system is on comes first, and the other type has a tab of its own.

In Apps, check [the apps you no longer want](docs/17b-apps-marked.png) and choose **Uninstall**. Each app goes the way it came: through the package manager, Flatpak, Snap or Steam, and an AppImage goes to the Trash. Then you can move the [caches, logs and settings](docs/17d-app-leftovers.png) that they left behind to the Trash.

Duplicates offers [symbolic links](docs/20d-symbolic-links.png) alongside hard links. A symbolic link can cross drives but stops working if its target moves or becomes unavailable.

## See what programs add to your desktop

Programs put entries in the menu that opens when you right-click a file, and many of them start by themselves. **System** lists both, with a switch beside every item. Nothing is deleted, so you can turn everything on again.

| The right-click menu | What starts by itself |
| --- | --- |
| [![Entries in the right-click menu sorted by file manager, each with a switch](docs/22-right-click-menu.png)](docs/22-right-click-menu.png) | [![Startup items with their command and a switch](docs/22b-startup-items.png)](docs/22b-startup-items.png) |
| Entries of Dolphin, Nemo, Caja, GNOME Files and Thunar. | Programs, services of your account and services of the computer are in one list. |

See [what the lists show and what a switch does](REFERENCE.md#right-click-menu-and-startup-items).

## Install on Linux

SpaceClarity needs a 64-bit PC with Ubuntu 22.04, Linux Mint 21, Debian 12, a current Fedora or openSUSE, or anything newer. Look for the package of your system under **Assets** on the [Releases page](../../releases). Then open a terminal in the folder that you saved it to.

| System | Command |
| --- | --- |
| Ubuntu, Linux Mint, Debian | `sudo apt install ./SpaceClarity-0.50.7-Linux-x64.deb` |
| Fedora | `sudo dnf install ./SpaceClarity-0.50.7-Linux-x64.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./SpaceClarity-0.50.7-Linux-x64.rpm` |

The package adds **SpaceClarity**, **SpaceClarity Help** and **Uninstall SpaceClarity** to the applications menu. Everyone who uses the computer can open SpaceClarity, and each person has settings, history and reports of their own.

To update, install the newer package in the same way. Your settings, history and saved reports stay in place.

To uninstall, close SpaceClarity and choose **Uninstall SpaceClarity** in the applications menu. The [uninstaller](uninstaller/README.md) asks for an administrator’s password and removes the application, its Help and its entries in the menu. Your settings, history and reports stay in your home folder, and a later installation uses them again.

To explore the app with fictional files and simulated cleanup, run

```sh
spaceclarity --demo
```

Choose **Scan My PC**, wait for **Scan Complete**, then select **View Results**. Open **Insights → Make Room** to try the 15 GiB game example. You can also open the bundled report directly with `spaceclarity --sample-report`.

## Storage and privacy

SpaceClarity keeps its files in your home folder, where only you can open them. It reads and writes AXON Next files with [serde_axon](https://crates.io/crates/serde_axon/1.2.0).

| Folder | What it holds |
| --- | --- |
| `~/.config/spaceclarity` | Your settings |
| `~/.local/share/spaceclarity` | Scan reports, drive readings, the cleanup history and exported result cards |

If your system sets `XDG_CONFIG_HOME` or `XDG_DATA_HOME`, the folders are there instead. The **Report Saved** message shows the path in use. SpaceClarity itself never goes online.

Open **Reports → Saved Reports** to see how much space the reports use. Select one or more reports, check their names and confirm to delete them permanently. To compare two of them, open **Insights → Compare**.

Automatic Disk Atlas reports keep folder totals and up to 1,000 of the largest files. For the full file list, choose **Save Report** on the live map. SpaceClarity saves a summary if the list would put the report over 512 MiB. Automatic saves pause at 50 reports or 1 GiB. You can change the count in **Settings → Automatic Reports**. SpaceClarity keeps existing reports until you choose to delete them.

To back up, fully exit SpaceClarity and copy both folders. Reports can contain personal file and folder names. To share cleanup totals without exposing those paths, use the [PNG result card](docs/08-share-card.png). See [Storage and privacy](REFERENCE.md#storage-and-privacy) for file locations, permissions and naming conventions.

## Translations

SpaceClarity speaks eleven languages: English, Canadian French, German, Spanish, Brazilian Portuguese, Vietnamese, Turkish, Russian, Japanese, Simplified Chinese and Korean. The [Languages](Languages) folder contains an editable AXON Next file for each. You can add a language without recompiling.

Start with [English](Languages/en.axn2) and follow the [translation guide](docs/TRANSLATING.md). Restart SpaceClarity and select the progress line under **Settings → Application → Language** to find missing entries or incorrect placeholders.

## Source layout

```text
src/SpaceClarity/
  Core/            Scanning, cleanup, drives, the Trash, file safety checks, reports,
                   startup items, the right-click menu and what an administrator does
  ViewModels/      Screen state, selections, background jobs and user actions
  Controls/        Shared buttons, fields, labels, progress bar, spinner, icons and logos
  MainWindow/      Slint window, page layouts, event loop, tray and prompts
  main.rs          Application entry point and command-line options
  administrator.rs The program that runs with an administrator’s rights
uninstaller/       The uninstaller, a program of its own that the packages carry
packaging/         The packages, the menu entries and the script that builds them
tests/             Checks of the command line, the packages and the libraries
```

[main.rs](src/SpaceClarity/main.rs) declares four Rust modules, one for each folder. The [view models](src/SpaceClarity/ViewModels/mod.rs) keep track of your selections. The [core](src/SpaceClarity/Core/mod.rs) checks each file again before cleanup. If something can’t go to the Trash, the [main window](src/SpaceClarity/MainWindow/mod.rs) asks whether to delete it permanently. Without an explicit yes, it stays where it is. The [controls](src/SpaceClarity/Controls/mod.rs) draw the progress indicator and the result card.

## Build from source

SpaceClarity uses Rust 2024 and [Slint](https://slint.dev/). Install stable Rust 1.96 or newer, a C compiler, pkg-config and the headers of Fontconfig.

| System | Command |
| --- | --- |
| Ubuntu, Linux Mint, Debian | `sudo apt install build-essential pkg-config libfontconfig-dev` |
| Fedora | `sudo dnf install gcc pkgconf-pkg-config fontconfig-devel` |
| openSUSE | `sudo zypper install gcc pkg-config fontconfig-devel` |

Run these commands from the repository root.

```sh
cargo test --locked
cargo build --release --locked --bins
target/release/spaceclarity
```

Cargo downloads the [libraries](DEPENDENCIES.md) in the versions that `Cargo.lock` names. A build looks for language files in a `Languages` folder beside the program and otherwise uses those of an installed SpaceClarity, so without either it shows English only. A build of your own uses the same settings, history and reports as an installed SpaceClarity. To keep them apart, set `XDG_CONFIG_HOME` and `XDG_DATA_HOME` to other folders.

This script builds both packages and leaves them in `target/packages`. It also needs `rpmbuild`, which Ubuntu and Debian have in the package `rpm`. See the [packaging notes](packaging/README.md).

```sh
bash packaging/build.sh
```

## Guides and contributions

* [Screenshot gallery](docs/SCREENSHOTS.md) · [Command-line reference](REFERENCE.md#command-line) · [Linux checks](docs/LINUX-VERIFICATION.md)
* [Contributing](CONTRIBUTING.md) · [Version history](CHANGELOG.md) · [Packaging notes](packaging/README.md)

The [illustrated help file](SpaceClarity-Help.html) opens in a web browser and works offline.

## Licence

SpaceClarity is free software under the [GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`).
