#!/usr/bin/env bash
# Debian sorts "1.0.0-beta.1" after "1.0.0", so the finished version would not
# be offered as an update. "1.0.0~beta.1" sorts before it.
#
#   scripts/fix-deb-version.sh path/to/package.deb
set -euo pipefail
deb=${1:?package missing}
version=$(dpkg-deb -f "$deb" Version)
[[ $version == *-* ]] || exit 0
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
dpkg-deb -R "$deb" "$dir/p"
sed -i "s/^Version: .*/Version: ${version/-/\~}/" "$dir/p/DEBIAN/control"
dpkg-deb --root-owner-group -b "$dir/p" "$dir/new.deb" >/dev/null
cp "$dir/new.deb" "$deb"
echo "$(basename "$deb"): version $(dpkg-deb -f "$deb" Version)"
