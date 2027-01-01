#!/bin/bash
# Installs the package on real systems in virtual machines, each with its own kernel, and lets each
# ping another device and be pinged, before and after a restart. README.md here says more.
#   run.sh <folder with the packages> <folder with meshnet-control and meshnet-relay> [<system>...]
# The systems stand in systems.txt. Without a name all of them are tried.
set -eu
[ $# -ge 2 ] || { sed -n 's/^#   //p' "$0" >&2; exit 2; }
# Git Bash would turn the paths inside the container into paths of Windows.
export MSYS_NO_PATHCONV=1
folder() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }
here=$(folder "$(dirname "$0")")
packages=$(folder "$1") servers=$(folder "$2")
shift 2
mkdir -p "$here/../../../target/machines"
logs=$(folder "$here/../../../target/machines")

docker build -q -t meshnet-machines - <"$here/Dockerfile" >/dev/null
# Each CPU has a server of its own: a space lets only 20 devices in by themselves in an hour.
running='' tables=''
for cpu in x64 arm64; do
    names=$(awk -v cpu="$cpu" -v wanted=" $* " \
        '!/^#/ && $2 == cpu && (wanted == "  " || index(wanted, " " $1 " ")) { print $1 }' "$here/systems.txt")
    [ -n "$names" ] || continue
    # shellcheck disable=SC2086 # these are words
    docker run --rm --privileged --name "meshnet-machines-$cpu" -v meshnet-images:/images \
        -v "$packages:/packages:ro" -v "$servers:/servers:ro" -v "$here:/lab:ro" -v "$logs:/logs" \
        meshnet-machines bash /lab/inside.sh "$cpu" $names &
    running="$running $!" tables="$tables $logs/table-$cpu.md"
done
[ -n "$running" ] || { echo "no such system in systems.txt" >&2; exit 2; }
result=0
for one in $running; do wait "$one" || result=1; done
# shellcheck disable=SC2086 # no spaces but those between them
(cd "$logs" && cat ${tables//"$logs/"/})
exit "$result"
