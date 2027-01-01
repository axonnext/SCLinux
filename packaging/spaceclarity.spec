# build.sh says where the FILES of the package are, and which RELEASE of SpaceClarity they are.
Name:           spaceclarity
Version:        %{RELEASE}
Release:        1
Summary:        Disk space analyser and cleanup utility
License:        GPL-3.0-only
Vendor:         Michael Lauzon
URL:            https://github.com/axonnext/SCLinux

# The programs are built and stripped already.
%global debug_package %{nil}
%global _build_id_links none
%global __strip /bin/true
%global __brp_mangle_shebangs %{nil}
%global _binary_payload w19.zstdio

# SpaceClarity opens these when it starts, on X11 or on Wayland.
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libdbus-1.so.3()(64bit)
Requires:       xdg-utils
Requires:       (xdg-desktop-portal or zenity)
# A portal that is installed does not start on every desktop.
Recommends:     zenity
# Drive Health asks it about the drives.
Recommends:     udisks2
Requires:       /usr/bin/pkexec

%description
SpaceClarity shows what takes up the space on your drives and lets you review
every cleanup before anything is removed. It maps a drive by folder and file
type, compares two scans, finds duplicate files and folders, and cleans the
caches of browsers, apps, games and development tools.

It also shows the health of your SSDs and hard disks, uninstalls apps with their
leftovers, and turns off entries in the right-click menu and programs that start
by themselves.

%install
cp -a %{FILES}/. %{buildroot}/

%files
%defattr(-,root,root,-)
/usr/bin/spaceclarity
/usr/libexec/spaceclarity
/usr/share/applications/io.github.axonnext.SpaceClarity*.desktop
/usr/share/doc/spaceclarity
/usr/share/icons/hicolor/*/apps/io.github.axonnext.SpaceClarity.*
/usr/share/metainfo/io.github.axonnext.SpaceClarity.metainfo.xml
/usr/share/polkit-1/actions/io.github.axonnext.SpaceClarity.policy
/usr/share/spaceclarity
