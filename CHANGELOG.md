# SpaceClarity changes

[Project overview](README.md) · [Reference](REFERENCE.md) · [Linux checks](docs/LINUX-VERIFICATION.md)

These notes cover SpaceClarity for Linux. Its version numbers are those of [SpaceClarity for Windows](https://github.com/axonnext/SpaceClarity), which has notes of its own.

## 0.50.7

**The first version for Linux.** It has the pages and features of SpaceClarity 0.50.7 for Windows and is made for Linux throughout.

**Packages.** There is a .deb for Ubuntu, Linux Mint and Debian, and an .rpm for Fedora and openSUSE. Both add SpaceClarity, its Help and its uninstaller to the applications menu.

**Cleanup.** The 16 categories look where Linux apps, Flatpaks and Snaps keep their files. **Old System Files** has old logs, earlier kernels, Flatpak runtimes that no app uses and earlier versions of Snap apps. **System Leftovers** has downloaded packages, crash dumps and old temporary files of the system.

**Administrator access.** SpaceClarity always runs with your own account’s rights. What belongs to the system is read and cleaned by a small program of its own, which the desktop starts after asking for an administrator’s password.

**Trash.** Downloads, leftover app folders, duplicates and what you select on the map go to the Trash of your desktop, also on other drives. SpaceClarity asks before it deletes something that can’t go there.

**Disk Atlas.** Sizes are what files take up on the drive, and a file with several names counts once. Other drives and Btrfs snapshots aren’t counted.

**Compress.** On a Btrfs drive, games and programs can be compressed with LZO, ZLIB or ZSTD.

**Apps.** Apps are uninstalled through the package manager, Flatpak, Snap or Steam. An AppImage goes to the Trash.

**System.** Right-Click Menu lists the entries of Dolphin, Nemo, Caja, GNOME Files and Thunar. Startup Items lists the programs and services that start by themselves.
