#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
# Installs SpaceClarity's .deb, opens its programs on a virtual display and removes the package again.
# This changes the whole computer, so it only runs where DISPOSABLE is yes.
#
# check-package.sh PACKAGE
set -euo pipefail
[ "${DISPOSABLE:-}" = yes ] || { echo "Set DISPOSABLE=yes on a computer that you can throw away." >&2; exit 2; }
package=$(realpath "$1")
fail() { echo "FAIL $*" >&2; exit 1; }

sudo apt-get install --yes "$package"
mapfile -t files < <(dpkg --listfiles spaceclarity)
[ "${#files[@]}" -gt 40 ] || fail "The package has only ${#files[@]} files."
# A computer can be set to leave out /usr/share/doc. SpaceClarity has to work without it.
changed=$(dpkg --verify spaceclarity | grep -v " /usr/share/doc/" || true)
[ -z "$changed" ] || fail "Installed files are not the ones in the package. $changed"
for entry in /usr/share/applications/io.github.axonnext.SpaceClarity*.desktop; do desktop-file-validate "$entry"; done
xmllint --noout --nonet /usr/share/metainfo/io.github.axonnext.SpaceClarity.metainfo.xml
xmllint --noout --nonet /usr/share/polkit-1/actions/io.github.axonnext.SpaceClarity.policy
echo "PASS installed"

home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
own() { env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_CACHE_HOME HOME="$home" "$@"; }
# Opens a program for a few seconds, with a home folder of its own.
open() {
    local status=0
    own xvfb-run --auto-servernum timeout 15 "$@" > "$home/output" 2>&1 || status=$?
    # timeout ends a program that is still open with this status.
    [ "$status" -eq 124 ] || { cat "$home/output" >&2; fail "$* closed by itself ($status)."; }
}
open /usr/bin/spaceclarity
[ -s "$home/.config/spaceclarity/settings.axn2" ] || fail "SpaceClarity wrote no settings."
for folder in .config/spaceclarity .local/share/spaceclarity; do
    [ "$(stat --format %a "$home/$folder")" = 700 ] || fail "Others can open $folder."
done
open /usr/bin/spaceclarity --demo
open /usr/bin/spaceclarity --sample-report
open /usr/libexec/spaceclarity/uninstall
[ -x /usr/bin/spaceclarity ] || fail "The uninstaller did not wait for an answer."
echo "PASS opened"

mkdir -p "$home/.cache/google-chrome/Default/Cache/Cache_Data"
head -c 300000 /dev/zero > "$home/.cache/google-chrome/Default/Cache/Cache_Data/data_1"
own spaceclarity --clean --preview --category browsers | tee "$home/preview"
grep --quiet "Google Chrome" "$home/preview" || fail "The cache was not found."
own spaceclarity --clean --apply --category browsers --yes
[ ! -e "$home/.cache/google-chrome/Default/Cache/Cache_Data/data_1" ] || fail "The cache is still there."
[ -d "$home/.cache/google-chrome/Default/Cache" ] || fail "Its folder is gone."
own spaceclarity --scan-report check.axn2 --map /usr/share/spaceclarity
[ -s "$home/.local/share/spaceclarity/check.axn2" ] || fail "There is no report."
echo "PASS cleaned"

# It only works for an administrator, and ends with the window that started it.
if sudo -u nobody /usr/libexec/spaceclarity/administrator < /dev/null > /dev/null 2>&1; then
    fail "Anybody can start it."
fi
sudo /usr/libexec/spaceclarity/administrator < /dev/null | grep --quiet --text 'Ready("' || fail "It is not ready."
echo "PASS administrator"

sudo apt-get remove --yes spaceclarity
if dpkg --status spaceclarity > /dev/null 2>&1; then fail "The package is still there."; fi
for file in "${files[@]}"; do
    case $file in
        *[Ss]pace[Cc]larity*) [ ! -e "$file" ] || fail "$file is still there." ;;
    esac
done
[ -s "$home/.config/spaceclarity/settings.axn2" ] || fail "The settings are gone."
echo "PASS removed"
