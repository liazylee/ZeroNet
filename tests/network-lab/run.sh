#!/usr/bin/env bash
# Runs the live demos on Linux without root and without touching this computer's network:
# each in a container of its own, which has no network and is removed afterwards.
#
# usage: run.sh                          all seven demos, side by side (about a minute)
#        run.sh <demo> [mode]            one of them: tunnel connectivity gateway relay
#                                        agent control cli
#        run.sh shell                    a root shell in the lab
#
# Needs Docker and a Rust toolchain from rustup. The repository is read-only in there; what
# is built goes to a Docker volume. To remove everything:
#        docker volume ls -q --filter label=meshnet-lab | xargs -r docker volume rm
#        docker image rm meshnet-lab
#
# The kernel is the one of this computer, so it may load modules such as nf_tables on demand.
# "tunnel kernel" needs its WireGuard. Whoever may use Docker is as powerful as root.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
demos=(tunnel connectivity gateway relay agent control cli)

usage() { sed -n 's/^# \{0,1\}//; 5,8p' "$0"; exit 2; }
script_of() {
    case $1 in
        tunnel | connectivity | gateway) echo "crates/$1/lab/demo.sh" ;;
        relay | agent | control | cli) echo "apps/$1/lab/demo.sh" ;;
        *) return 1 ;;
    esac
}

[ $# -eq 0 ] || [ "$1" = shell ] || script_of "$1" >/dev/null || usage
[ -c /dev/net/tun ] || { echo "/dev/net/tun is missing. Load it with: sudo modprobe tun" >&2; exit 1; }
export PATH="$PATH:$HOME/.cargo/bin"
missing() { echo "$1. See \"The lab\" in docs/dev/testing.md" >&2; exit 1; }
command -v rustc >/dev/null || missing "there is no Rust for the user $(id -un): install it from https://rustup.rs"
command -v docker >/dev/null || missing "Docker is not installed"
docker info >/dev/null 2>&1 || missing "$(id -un) cannot use Docker: it does not run, or you are not in the group docker"
toolchain=$(cd "$repo" && rustc --print sysroot)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
# The lab has no network, so everything is downloaded before.
cargo fetch --quiet --locked --manifest-path "$repo/Cargo.toml"
# Without a newer builder, Docker prints a warning each time that says nothing about us.
output=$(docker build --quiet --tag meshnet-lab "$here" 2>&1) || { echo "$output" >&2; exit 1; }
# One for each copy of the repository, such as a git worktree. All are at /repo in the lab, and
# cargo would take what it built from another one for up to date.
volume=meshnet-lab-$(printf %s "$repo" | sha256sum | cut -c1-12)
docker volume create --label meshnet-lab="$repo" "$volume" >/dev/null

# Less than --privileged: no devices of this computer except the one for virtual cards.
# SYS_ADMIN and the three "unconfined" are what making network namespaces needs.
lab() { # lab [DOCKER OPTION...] -- COMMAND...
    local options=()
    while [ "$1" != -- ]; do options+=("$1"); shift; done
    shift
    # It may name another place for what is downloaded, such as a mirror.
    [ ! -e "$cargo_home/config.toml" ] || options+=(--volume "$cargo_home/config.toml:/opt/cargo/config.toml:ro")
    # Ctrl-C is for the program that runs at that moment too, not only for the script.
    docker run --rm --init --env TINI_KILL_PROCESS_GROUP=1 --network none \
        --cap-add NET_ADMIN --cap-add SYS_ADMIN --cap-add NET_RAW --cap-add SYS_PTRACE \
        --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
        --security-opt systempaths=unconfined \
        --device /dev/net/tun --tmpfs /run:exec --tmpfs /tmp:exec \
        --volume "$repo:/repo:ro" --workdir /repo \
        --volume "$toolchain:/opt/rust:ro" --env PATH=/opt/rust/bin:/usr/sbin:/usr/bin:/sbin:/bin \
        --volume "$cargo_home/registry:/opt/cargo/registry:ro" --env CARGO_HOME=/opt/cargo \
        --env CARGO_NET_OFFLINE=true \
        --volume "$volume:/target" --env CARGO_TARGET_DIR=/target \
        "${options[@]}" meshnet-lab "$@"
}

case ${1:-all} in
    shell) lab --interactive --tty -- bash ;;
    all)
        logs=$(mktemp -d /tmp/meshnet-lab.XXXXXX)
        echo "logs are in $logs"
        run_one() {
            local result=PASS
            lab --env MESHNET_BUILT=1 -- bash "$(script_of "$1")" >"$logs/$1.log" 2>&1 || result=FAIL
            echo "$result  $1"
            [ $result = PASS ]
        }
        # Once for all: each would build a different part, and exchange programs that others run.
        echo "building..."
        lab -- cargo build --quiet --locked --workspace --bins --examples
        running=()
        for demo in "${demos[@]}"; do run_one "$demo" & running+=($!); done
        failed=0
        for pid in "${running[@]}"; do wait "$pid" || failed=1; done
        exit $failed
        ;;
    *)
        demo=$1
        shift
        lab -- bash "$(script_of "$demo")" "$@"
        ;;
esac
