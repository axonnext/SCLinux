# SpaceClarity dependency review

[Project overview](README.md) · [Third-party notices](ThirdParty.txt)

## Current Linux builds

Cargo downloads every library from [crates.io](https://crates.io) while it builds, in the version that `Cargo.lock` names, and checks the SHA-256 digest of each one. No library is patched, forked or kept in this repository.

SpaceClarity, its administrator’s program and its uninstaller are built from the same locked libraries. The application has no built-in updater and makes no connections of its own.

SpaceClarity reads and writes its documents with serde_axon alone. The Slint compiler uses serde_json while the application is built. It isn’t part of the programs.

| Dependency scope | Libraries | Library versions | In more than one version |
|---|---:|---:|---:|
| Excluding procedural macros | 275 | 289 | 13 |
| Normal dependencies, including procedural macros | 338 | 356 | 16 |
| Normal and build dependencies | 348 | 366 | 16 |

Each version is counted once, however many libraries use it. Counts exclude SpaceClarity. The first row is what the linker chooses from. None of these counts measures how much code ends up in the programs. The lockfile also records dependencies for other systems and for optional backends that a Linux build never uses.

## Direct dependencies

| Library | Version | What SpaceClarity uses it for |
|---|---|---|
| `slint` | 1.19.1 | The desktop interface |
| `serde_axon` | 1.2.0 | Settings, reports, the history, language files and what it says to the administrator’s program |
| `serde` | 1.0.229 | The records in those documents |
| `image` | 0.25.10 | The result card, the icon and the screenshots |
| `ab_glyph` | 0.2.32 | The letters on the result card |
| `chrono` | 0.4.45 | The date and time where you are |
| `regex` | 1.13.2 | Regular expressions in the Disk Atlas search |
| `rfd` | 0.18.0 | The desktop’s folder and file dialogs |
| `arboard` | 3.7.0 | The clipboard |
| `zbus` | 5.19.0 | The desktop’s tray, notifications and file manager, systemd and UDisks2 |
| `libc` | 0.2.191 | Calls to Linux that Rust’s own library doesn’t have, such as moving a file without replacing another |
| `slint-build` | 1.19.1 | Compiling the interface |
| `resvg` | 0.49.0 | Checking the drawings while it builds |

## Libraries and programs of the system

The programs load these libraries of the system when they start. The packages ask for them.

| Library | Needed for |
|---|---|
| glibc 2.35 or newer | Everything |
| Fontconfig | Finding fonts |
| libX11, libX11-xcb, libXcursor, libXi, libxcb | Windows on X11 |
| libwayland-client | Windows on Wayland |
| libxkbcommon | The keyboard |
| libdbus | The desktop’s file dialogs |

SpaceClarity draws its window with the processor, so it needs no graphics driver. It starts these programs if they are there:

| Program | What for |
|---|---|
| `pkexec` | Asks for an administrator’s password and starts the administrator’s program |
| `xdg-open` | Opens the Help, the licence and folders |
| `zenity` | Choosing files and folders where the desktop has no dialog of its own |
| `apt-get`, `dpkg-query`, `dnf`, `zypper`, `rpm`, `pacman`, `flatpak`, `snap` | Installing and uninstalling apps, and finding old kernels, runtimes and earlier versions |
| `docker` | Measuring and pruning its build cache |
| `steam` | Uninstalling a game |
| `systemctl` | Turning services on and off |
| `gsettings` | Turning extensions of Nemo and Caja on and off |

## Why sixteen names have multiple versions

| Library | Versions | Requirements |
|---|---|---|
| `smithay-client-toolkit`, `calloop`, `calloop-wayland-source` | 0.19.2 and 0.20.0, 0.13.0 and 0.14.5, 0.3.0 and 0.4.1 | winit 0.30 requires the older ones for its windows on Wayland. The clipboard of Slint uses the newer ones. |
| `rustix`, `linux-raw-sys` | 0.38.44 and 1.1.6, 0.4.15 and 0.12.1 | winit 0.30 requires the older ones. |
| `thiserror`, `thiserror-impl` | 1.0.69, 2.0.21 | The older Wayland libraries of winit require 1. |
| `tiny-skia`, `tiny-skia-path` | 0.11.4, 0.12.0 | winit draws the title bar on Wayland with 0.11. Slint uses 0.12. |
| `hashbrown`, `foldhash` | 0.14.5, 0.15.5, 0.16.1 and 0.17.2, 0.1.5 and 0.2.0 | indexmap and the font libraries use hashbrown 0.17. clru, a cache in Slint, requires 0.16. petgraph, which the clipboard on Wayland brings along, requires 0.15 with foldhash 0.1. rowan, which only the Slint compiler uses, requires 0.14. |
| `miniz_oxide` | 0.8.9, 0.9.1 | png requires 0.8. flate2 uses 0.9. |
| `phf`, `phf_shared` | 0.12.1, 0.14.0 | chrono-tz requires 0.12. The accessibility library uses 0.14. |
| `smol_str` | 0.2.2, 0.3.7 | winit needs 0.2 in the program. The Slint compiler needs 0.3. |
| `syn` | 2.0.119, 3.0.10 | Procedural macros only. Neither version is part of the programs. |

## How to reproduce the counts

Run the following from the repository root. Count distinct names and versions after ignoring repeated references marked with an asterisk.

```sh
cargo tree --locked --target x86_64-unknown-linux-gnu --edges normal,no-proc-macro --prefix none
cargo tree --locked --target x86_64-unknown-linux-gnu --edges normal --prefix none
cargo tree --locked --target x86_64-unknown-linux-gnu --edges normal,build --prefix none
```

The Linux workflow runs [check-duplicates.sh](.github/workflows/check-duplicates.sh). It rejects a library that newly comes in twice and an increase beyond the versions above. Fewer versions always pass. It also requires a licence text in [ThirdParty.txt](ThirdParty.txt) for every library in the programs.
