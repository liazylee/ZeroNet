#!/bin/sh
# Makes the package for Linux on x64, from programs that are built already:
#   cargo build --release --locked --target x86_64-unknown-linux-musl -p meshnet-agent -p meshnet-cli
#   packaging/linux/build.sh <folder with the programs> [<folder for the package>]
# In it is one folder, meshnet, with install.sh, meshnet, meshnet-agent and the licences of the
# libraries in them. Needs Python 3, and musl-tools to build the programs.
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
# Programs that bring their own C library run on every Linux, old or small.
for program in meshnet meshnet-agent; do
    if ldd "$programs/$program" 2>/dev/null | grep -q '=>'; then
        echo "$programs/$program needs libraries of this computer. Build it as it says above" >&2
        exit 1
    fi
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/meshnet"
install -m 755 "$here/install.sh" "$programs/meshnet" "$programs/meshnet-agent" "$work/meshnet"
install -m 644 "$here/../../LICENSE" "$work/meshnet/license.txt"
python3 "$here/../licenses.py" x86_64-unknown-linux-musl "$work/meshnet/third-party-licenses.txt"
mkdir -p "$to"
# Whoever unpacks it as root should not get files of the user who made it.
tar -C "$work" --owner=root:0 --group=root:0 --numeric-owner -czf "$to/$name" meshnet
tar -tvzf "$to/$name"
echo "$to/$name"
