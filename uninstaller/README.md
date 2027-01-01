# SpaceClarity uninstaller

[Project overview](../README.md) · [Packaging notes](../packaging/README.md) · [Linux checks](../docs/LINUX-VERIFICATION.md)

The uninstaller is a program of its own. The packages carry it and install it with SpaceClarity.

## Uninstall SpaceClarity

Close SpaceClarity, also in the tray, and choose **Uninstall SpaceClarity** in the applications menu. Choose **Uninstall** and enter an administrator’s password when your desktop asks for it. Everybody who uses the computer shares the application, so it is removed for all of them.

You can also remove the package `spaceclarity` with your software manager, or with `sudo apt remove spaceclarity`, `sudo dnf remove spaceclarity` or `sudo zypper remove spaceclarity`.

## What it removes, and what stays

| What | Where it is | |
|---|---|---|
| The application, its Help and its menu entries | The package `spaceclarity` | Removed |
| The entry that opens SpaceClarity when you sign in | `~/.config/autostart` | Removed, if it opens the application of the package |
| Settings | `~/.config/spaceclarity` | Stays |
| Reports, history and result cards | `~/.local/share/spaceclarity` | Stays |
| Language files that you added | `/usr/share/spaceclarity/Languages` | Stays |

A later installation uses your settings and your history again. To delete them as well, delete the two folders. If your system sets `XDG_CONFIG_HOME` or `XDG_DATA_HOME`, they are there instead. The window of the uninstaller shows where yours are.

If SpaceClarity is open, if you close the question for the password or if the package manager stops, nothing is removed. The window says why.

## Source

| File | What it does |
|---|---|
| [main.rs](main.rs) | Runs the steps in their order |
| [window.slint](window.slint), [window.rs](window.rs) | The window, its texts and its test |

The uninstaller is compiled with SpaceClarity’s own [core](../src/SpaceClarity/Core/mod.rs). The same code uninstalls other apps in **Insights → Apps**: the [program with an administrator’s rights](../src/SpaceClarity/Core/administrator/mod.rs) hands the package to the package manager.
