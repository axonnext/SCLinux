#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds SpaceClarity for 64-bit Linux and packs it in a .deb (Debian, Ubuntu, Linux Mint) and an .rpm
# (Fedora, openSUSE) with the same files. The packages are left in target/packages.
#
# It needs Rust, a C compiler, pkg-config, the Fontconfig headers, dpkg-deb and rpmbuild.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
target=${CARGO_TARGET_DIR:-target}
packages=$target/packages
files=$packages/files
app=io.github.axonnext.SpaceClarity

# The programs do not have to name the folders of the computer that they were built on.
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=/usr/src/spaceclarity"
RUSTFLAGS+=" --remap-path-prefix=$(realpath -m "$target")=/usr/src/spaceclarity/target"
RUSTFLAGS+=" --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/usr/src/cargo"
export RUSTFLAGS
cargo build --release --locked --bins

rm -rf "$packages"
mkdir -p "$files"

# put MODE FILE PLACE
put() { install -D -m "$1" "$2" "$files/usr/$3"; }

put 755 "$target/release/spaceclarity" bin/spaceclarity
put 755 "$target/release/administrator" libexec/spaceclarity/administrator
put 755 "$target/release/uninstall" libexec/spaceclarity/uninstall
for entry in "$app" "$app.Help" "$app.Uninstall"; do
    put 644 "packaging/$entry.desktop" "share/applications/$entry.desktop"
done
put 644 assets/logo.svg "share/icons/hicolor/scalable/apps/$app.svg"
for size in 16 24 32 48 64 128; do
    put 644 "assets/icons/spaceclarity-$size.png" "share/icons/hicolor/${size}x$size/apps/$app.png"
done
put 644 assets/logo.png "share/icons/hicolor/256x256/apps/$app.png"
put 644 "packaging/$app.metainfo.xml" "share/metainfo/$app.metainfo.xml"
put 644 "packaging/$app.policy" "share/polkit-1/actions/$app.policy"
for text in Languages/*.axn2; do
    put 644 "$text" "share/spaceclarity/$text"
done
for text in SpaceClarity-Help.html GPLv3.html LICENSE ThirdParty.txt CHANGELOG.md packaging/copyright; do
    put 644 "$text" "share/doc/spaceclarity/$(basename "$text")"
done
# The Help opens it in the folder beside it.
put 644 Languages/SpaceClarity-Translation-Guide.html \
    share/doc/spaceclarity/Languages/SpaceClarity-Translation-Guide.html

# The oldest C library that has everything the programs name. An older one prints a warning even for
# functions that they can do without.
glibc=$(readelf -VW "$files"/usr/bin/* "$files"/usr/libexec/spaceclarity/* |
    grep -o 'Name: GLIBC_[0-9.]*' | sed 's/.*_//' | sort -V | tail -n 1)
[ -n "$glibc" ]

deb=$packages/deb
mkdir -p "$deb/DEBIAN"
cp -a "$files/usr" "$deb/usr"
sed -e "s/@VERSION@/$version/" -e "s/@GLIBC@/$glibc/" \
    -e "s/@SIZE@/$(du -sk "$deb/usr" | cut -f 1)/" packaging/control > "$deb/DEBIAN/control"
(cd "$deb" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group -Zxz --build "$deb" "$packages/SpaceClarity-$version-Linux-x64.deb"

rpmbuild -bb --quiet --target x86_64 \
    --define "_topdir $(realpath "$packages")/rpm" \
    --define "_rpmdir $(realpath "$packages")/rpm" \
    --define "_rpmfilename spaceclarity.rpm" \
    --define "FILES $(realpath "$files")" \
    --define "RELEASE $version" \
    packaging/spaceclarity.spec
mv "$packages/rpm/spaceclarity.rpm" "$packages/SpaceClarity-$version-Linux-x64.rpm"

rm -rf "$files" "$deb" "$packages/rpm"
(cd "$packages" && sha256sum SpaceClarity-*)
