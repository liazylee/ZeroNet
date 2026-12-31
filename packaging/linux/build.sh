#!/bin/sh
# Makes the package for Linux on x64, from programs that are built already:
#   cargo build --release --locked -p meshnet-agent -p meshnet-cli
#   packaging/linux/build.sh <folder with the programs> [<folder for the package>]
# In it is one folder, meshnet, with install.sh, meshnet and meshnet-agent.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
case $# in
1 | 2) ;;
*)
    sed -n 's/^#   //p' "$0" >&2
    exit 2
    ;;
esac
programs=$1
to=${2-$here/../../target/packages}
name=meshnet-linux-x64.tar.gz
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/meshnet"
install -m 755 "$here/install.sh" "$programs/meshnet" "$programs/meshnet-agent" "$work/meshnet"
mkdir -p "$to"
# Whoever unpacks it as root should not get files of the user who made it.
tar -C "$work" --owner=root:0 --group=root:0 --numeric-owner -czf "$to/$name" meshnet
tar -tvzf "$to/$name"
echo "$to/$name"
