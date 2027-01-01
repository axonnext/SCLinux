# SpaceClarity 0.50.7 on Linux

[Project overview](../README.md) · [Uninstaller](../uninstaller/README.md) · [Packaging notes](../packaging/README.md)

The first two sections say where this version was tried and what is still open. The rest tells you how to check it yourself.

## What was tried

The packages of 0.50.7 were installed on these systems on 1 January 2027.

| System | Desktop | Package |
| --- | --- | --- |
| Ubuntu 24.04 | Openbox on X11 | `.deb`, with `apt` |
| Debian 13 | KDE Plasma 6, Xfce and Cinnamon on X11, GNOME 48 on Wayland | `.deb`, with `apt` |
| Fedora 43 | X11 without a desktop | `.rpm`, with `dnf` 5 |
| Fedora 36, which has glibc 2.35 like Ubuntu 22.04 | X11 without a desktop | `.rpm`, with `dnf` 4 |
| openSUSE Leap 16.0 | X11 without a desktop | `.rpm`, with `zypper` |

On each of them SpaceClarity opened, got administrator access, scanned the system and uninstalled an app with the package manager. Then its own uninstaller removed it. The settings and reports stayed.

These were tried on Ubuntu or Debian as well, with made-up files:

* Cleanup with the Trash, and with permanent deletion.
* Disk Atlas with its views, Duplicates, Compare, Rewind and Live Activity.
* Compress on a Btrfs drive. The space it freed was the space it had estimated.
* An earlier kernel and a Flatpak runtime that no app needed, removed from **Old System Files**.
* A Flatpak app, uninstalled with the password and on a computer that doesn’t ask for it.
* A `.deb` package, installed and compared in **Installs**.
* Startup Items, and the right-click menu of the desktop’s file manager.
* The tray icon on KDE, Xfce and Cinnamon. GNOME has no place for it, and SpaceClarity says so.
* The password dialog, with the right password, with a wrong one and cancelled.
* Help from Settings, with a browser and without one.

Everything ran in containers on a server, with a virtual screen and without a graphics card.

## What was not tried

* **A real computer.** Graphics cards, several screens, the display scaling of the desktop, batteries and sleep are open.
* **Other versions.** Ubuntu 22.04 and 26.04, Debian 12, Linux Mint, openSUSE Leap 15.6 and Arch Linux are open. Ubuntu 22.04 and 26.04 and Debian 12 have every package that the `.deb` asks for.
* **Drive Health with a real drive.** The tests use answers that SSDs and hard disks gave elsewhere.
* **Snap, and Steam with games.** The tests use folders and tables that look like theirs.
* **KDE, Xfce and Cinnamon on Wayland.**

## Run the source checks

Open a terminal in the repository root of a fresh checkout, with the [build tools](../README.md#build-from-source) installed.

```sh
cargo test --locked
bash packaging/build.sh
```

The tests use made-up files in the temporary folder. They need no desktop and no administrator, and they leave an installed copy of SpaceClarity alone. The ones that compress for real do nothing unless the temporary folder is on a Btrfs drive. Name one to run them.

```sh
TMPDIR=/mnt/btrfs/tests cargo test --locked --bin spaceclarity -- compact compress
```

The next script installs the `.deb`, opens its programs on a virtual screen, cleans a made-up cache and removes the package again. It changes the whole computer, so it only runs where you allow that.

```sh
DISPOSABLE=yes bash tests/check-package.sh target/packages/SpaceClarity-0.50.7-Linux-x64.deb
```

## Check the package

Use a virtual machine with a restore point and no personal files. Record each check separately.

1. **First installation.** Install the package with the [command for the system](../README.md#install-on-linux).
2. **What it installs.** Look for **SpaceClarity**, **SpaceClarity Help** and **Uninstall SpaceClarity** in the applications menu, each with the icon of SpaceClarity. Open each one. The panel or dock has to show the same icon while a window is open.
3. **First launch.** Open SpaceClarity and change a setting. Check that `~/.config/spaceclarity` and `~/.local/share/spaceclarity` belong to you and that nobody else can open them. Sign in as another user and confirm that SpaceClarity starts there without your settings and history.
4. **One window.** Start SpaceClarity again while it is open. Its window has to come to the front, and there must not be a second one.
5. **Uninstaller.** Leave SpaceClarity open and choose **Uninstall SpaceClarity**. It has to ask you to close SpaceClarity first. Close it, start over and cancel the password. Nothing may be gone. Then enter the password. The three entries in the applications menu and `/usr/bin/spaceclarity` have to be gone, and the two folders of step 3 have to be there.
6. **Once more.** Install the package again. Your settings and history have to come back.

## Check the app on a desktop

1. **Administrator access.** Choose **Administrator Access** on Home. Cancel the password once, then enter a wrong one, then the right one. Scan again and check that **System Leftovers** and **Old System Files** have sizes.
2. **Nothing by itself.** After a scan, check that no entry of the system, of your projects or of the Trash is selected. **Review Cleanup** has to list everything that will go, and **Cancel** has to leave it.
3. **Trash.** Clean an old installer and a leftover folder with **Send Downloads and Leftover App Folders to the Trash** turned on. Restore both with the Trash of your file manager and compare them with the originals. Repeat on a USB stick with FAT or exFAT.
4. **No Trash.** Try the same on a drive where your account can’t make a Trash. SpaceClarity has to ask before it deletes anything for good, and **No** has to leave the file.
5. **Earlier kernels.** Install a third kernel. **Old System Files** has to list only the oldest one. Remove it, restart the computer and check that it starts.
6. **Drives.** Compare Disk Atlas with `du -x` for a folder that you know. Plug in a USB stick and check that it appears after **Refresh Drives**. Open **Insights → Drive Health** and compare the temperature and the hours with `smartctl -a`.
7. **Uninstall apps.** In **Insights → Apps**, uninstall a package, a Flatpak, a Snap and an AppImage that you can do without. An app that another package needs has to stay. Check that nothing else went along.
8. **Startup Items and right-click menu.** Turn off a program in **System → Startup Items**, sign out and in again and check that it stayed off. Turn it on again. Turn off an entry in **Right-Click Menu** and look for it in the file manager.
9. **Tray and reminders.** Turn on **Keep SpaceClarity in the System Tray**, close the window and open it again from the icon. Set the reminder for low space above the space that is free and wait for the notification. Turn on **Start When I Sign In**, sign out and in again and look for the icon.
10. **Look and language.** Check the window at 100%, 125% and 150% scaling, in both appearances and in your language. Move it between two screens with different scaling.
11. **Help.** Disconnect from the network and choose **Open Help** in Settings. Do this with Firefox on Ubuntu too, which is a Snap and can only read some folders. Open the guide for translators from there.

Record the version of SpaceClarity, the distribution and its version, the desktop, X11 or Wayland, what you expected, what you saw and the exact words of any message. Mark checks that you haven’t run as open. Go back to the restore point afterwards.
