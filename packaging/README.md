# SpaceClarity packages

[Project overview](../README.md) · [Uninstaller](../uninstaller/README.md) · [Linux checks](../docs/LINUX-VERIFICATION.md)

`bash packaging/build.sh` builds SpaceClarity with its two smaller programs and packs them twice, with the same files:

* `target/packages/SpaceClarity-0.50.7-Linux-x64.deb` for Ubuntu, Linux Mint and Debian
* `target/packages/SpaceClarity-0.50.7-Linux-x64.rpm` for Fedora and openSUSE

It ends with the SHA-256 digest of each. Besides the [build tools](../README.md#build-from-source) it needs `dpkg-deb` and `rpmbuild`. On Ubuntu and Debian, install the package `rpm`.

## Which systems the packages run on

The programs need glibc 2.35 or newer, so the packages run on Ubuntu 22.04, Debian 12, openSUSE Leap 15.6 and anything newer. The script reads the version from the finished programs and writes it into the .deb. The .rpm lists what it needs by itself. Programs built on a newer system can need a newer glibc. The [workflow](../.github/workflows/linux.yml) builds on Ubuntu 24.04 and checks that 2.35 is still enough.

Both packages ask for Fontconfig, the libraries of X11 and Wayland, `xdg-utils`, a file dialog (a desktop portal or `zenity`) and `pkexec`. They recommend `zenity` beside a portal, because an installed portal does not start on every desktop, and `udisks2`, which Drive Health asks about the drives. [Dependencies](../DEPENDENCIES.md#libraries-and-programs-of-the-system) says what each is for.

## What they install

| Path | What it is |
|---|---|
| `/usr/bin/spaceclarity` | SpaceClarity |
| `/usr/libexec/spaceclarity/administrator` | The [program with an administrator’s rights](../REFERENCE.md#administrator-access). SpaceClarity starts it through `pkexec`. |
| `/usr/libexec/spaceclarity/uninstall` | The [uninstaller](../uninstaller/README.md) |
| `/usr/share/spaceclarity/Languages` | The language files |
| `/usr/share/applications` | The menu entries **SpaceClarity**, **SpaceClarity Help** and **Uninstall SpaceClarity** |
| `/usr/share/icons/hicolor` | The icon |
| `/usr/share/metainfo` | The description that software managers show |
| `/usr/share/polkit-1/actions` | What the desktop says when it asks for the password |
| `/usr/share/doc/spaceclarity` | The offline Help, the translation guide, the licences and the changelog |

Both guides are in `/usr/share/doc` because Firefox on Ubuntu is a snap, which can read that folder but not the others in `/usr/share`.

The packages run no scripts of their own when they are installed or removed. They never touch anything in a home folder.

## Checking a package

```sh
dpkg-deb --info target/packages/SpaceClarity-0.50.7-Linux-x64.deb
dpkg-deb --contents target/packages/SpaceClarity-0.50.7-Linux-x64.deb
rpm --query --package --requires --list target/packages/SpaceClarity-0.50.7-Linux-x64.rpm
```

The packages are not signed. `zypper` asks about that, so the installation command for openSUSE allows it.
