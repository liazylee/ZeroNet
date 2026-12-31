#!/bin/sh
# Puts the package for one platform together, from programs that are built already.
#   packaging/build.sh windows-x64 <folder with the programs> <wintun.dll>
#   packaging/build.sh linux-x64   <folder with the programs>
#   packaging/build.sh macos-arm64 <folder with the programs>
# The programs are meshnet-agent and meshnet. wintun.dll is not in this repository: take the
# one for amd64 from https://www.wintun.net.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
case "$#:${1-}" in
3:windows-x64) installer=windows/install.ps1 exe=.exe ;;
2:linux-x64) installer=linux/install.sh exe='' ;;
2:macos-arm64) installer=macos/install.sh exe='' ;;
*)
    sed -n 's/^#   //p' "$0" >&2
    exit 2
    ;;
esac
package=$here/../target/MeshNet-trio/$1
mkdir -p "$package"
cp "$here/$installer" "$2/meshnet-agent$exe" "$2/meshnet$exe" "$package"
[ -z "$exe" ] || cp "$3" "$package/wintun.dll"
chmod 755 "$package/${installer#*/}" "$package/meshnet-agent$exe" "$package/meshnet$exe"
ls -l "$package"
