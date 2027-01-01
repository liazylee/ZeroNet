#!/bin/sh
# Makes the package for every Linux on one kind of CPU, from programs that are built already:
#   cargo build --release --locked --target x86_64-unknown-linux-musl -p meshnet-agent -p meshnet-cli
#   packaging/linux/build.sh <folder with the programs> [<folder for the package>]
# In it is one folder, meshnet, with install.sh, meshnet, meshnet-agent and the licences of the
# libraries in them. The programs say which CPU they are for: x86_64 or aarch64, then named x64
# and arm64. Needs Python 3 and readelf, and musl-tools to build the programs.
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
wrong() {
    echo "$programs/$program $1. Build it as it says above" >&2
    exit 1
}
cpu=
for program in meshnet meshnet-agent; do
    case $(readelf -h "$programs/$program" | sed -n 's/^ *Machine: *//p') in
    *X86-64) its=x86_64 ;;
    AArch64) its=aarch64 ;;
    *) wrong "is for another CPU" ;;
    esac
    [ "${cpu:=$its}" = "$its" ] || wrong "is for another CPU than meshnet"
    # Programs that bring their own C library run on every Linux, old or small.
    ! readelf -ld "$programs/$program" | grep -Eq 'NEEDED|INTERP' ||
        wrong "needs libraries of the computer"
done
case $cpu in
x86_64) name=meshnet-linux-x64.tar.gz ;;
aarch64) name=meshnet-linux-arm64.tar.gz ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/meshnet"
install -m 755 "$here/install.sh" "$programs/meshnet" "$programs/meshnet-agent" "$work/meshnet"
install -m 644 "$here/../../LICENSE" "$work/meshnet/license.txt"
python3 "$here/../licenses.py" "$cpu-unknown-linux-musl" "$work/meshnet/third-party-licenses.txt"
mkdir -p "$to"
# Whoever unpacks it as root should not get files of the user who made it.
tar -C "$work" --owner=root:0 --group=root:0 --numeric-owner -czf "$to/$name" meshnet
tar -tvzf "$to/$name"
echo "$to/$name"
