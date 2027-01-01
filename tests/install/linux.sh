#!/bin/bash
# Installs and removes MeshNet for real, with systemd and a card, and looks from outside at what a
# person would rely on. It stops at nothing: it removes the MeshNet of this computer with its keys.
# Only for computers that are thrown away afterwards. README.md here says how to run it.
#   linux.sh <programs> <meshnet-linux-....tar.gz> <folder for logs>
# <programs>  has meshnet-agent, meshnet-control, meshnet-relay and examples/visitor
set -u
[ $# = 3 ] || { sed -n 's/^#   //p' "$0" >&2; exit 2; }
[ "${MESHNET_DISPOSABLE_COMPUTER-}" = yes ] || {
    echo 'This changes the computer for real. Set MESHNET_DISPOSABLE_COMPUTER to "yes" only where nobody needs it afterwards.' >&2
    exit 2
}
[ "$(id -u)" != 0 ] || { echo 'Run this as an ordinary user who may use sudo without a password.' >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
programs=$(cd "$1" && pwd) archive=$2
mkdir -p "$3"
logs=$(cd "$3" && pwd)
data=/var/lib/meshnet-agent
unit=/etc/systemd/system/meshnet-agent.service

# shellcheck source=tests/install/common.sh
. "$here/common.sh"

meshnet() { /usr/local/bin/meshnet "$@"; }
# Of the service, as systemd knows it.
agent() { systemctl show -P MainPID meshnet-agent.service; }
agents() { pgrep -f '^/usr/local/bin/meshnet-agent' | tr '\n' ' ' | sed 's/ $//'; }
has_card() { ip -4 addr show meshnet0 && ip -4 addr show meshnet0 | grep -q "inet $1/"; }
no_card() { ! ip link show meshnet0 2>&1; }
reaches() { ping -c 1 -W 2 "$1"; }
connected() { # <what> <address> [seconds]
    must "$1: connected" "${3-60}" in_place "$2"
    that "$1: the card is there with $2" 10 has_card "$2"
    same "$1: one agent, and it is the service" "$(agents)" "$(agent)"
}
another() { local now; now=$(agent); echo "$now"; [ "$now" != 0 ] && [ "$now" != "$1" ]; }
refused() { local said; said=$("$@" 2>&1) && { echo "it works: $said"; return 1; }; echo "$said"; }

clean_up() {
    kill "$server" 2>/dev/null
    pkill -f 'hello from desk'
    sudo journalctl -u meshnet-agent.service --no-pager >"$logs/agent.txt" 2>&1
}
trap clean_up EXIT

echo "$(. /etc/os-release && echo "$PRETTY_NAME"), $(uname -mr), $(id -un), $(systemctl --version | head -n 1)"
ip -br -4 addr
start_server
work=$(mktemp -d)
tar -C "$work" -xzf "$archive"
installer=$work/meshnet/install.sh
same 'the archive' "$(ls "$work/meshnet" | tr '\n' ' ')" 'install.sh license.txt meshnet meshnet-agent third-party-licenses.txt '

echo "note   it needs $(objdump -T "$work/meshnet/meshnet" "$work/meshnet/meshnet-agent" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)"

part 'a folder for programs in which everybody may write'
# GitHub's computers have it like that.
sudo chmod 777 /usr/local/bin
that 'install.sh refuses it' 0 refused sudo "$installer" "$lab" desk
that 'and says why' 0 grep -q 'other users can write to /usr/local/bin' <<<"$why"
that 'nothing was installed' 0 gone "$unit"
sudo chown root:root /usr/local /usr/local/bin
sudo chmod 755 /usr/local /usr/local/bin

part 'a new installation with one key'
must 'install.sh with a key' 0 sudo "$installer" "$lab" desk
desk=$(device lab desk | jq -r .address)
connected 'after it' "$desk"
that 'it reaches another device' 30 reaches "$laptop_lab"
that 'it starts with this computer' 0 systemctl is-enabled meshnet-agent.service
that 'meshnet diagnose finds nothing' 10 says 0 diagnose
rights() { sudo stat -c '%U:%G %a %n' "$@" | tr '\n' ','; }
same 'who may do what' "$(rights "$data" "$data/node" "$data/node/path.key" "$data/node/tunnel.key" "$data/spaces.json" /usr/local/bin/meshnet-agent)" \
    "root:root 700 $data,root:root 700 $data/node,root:root 600 $data/node/path.key,root:root 600 $data/node/tunnel.key,root:root 600 $data/spaces.json,root:root 755 /usr/local/bin/meshnet-agent,"
first=$(device lab desk)

part 'the same package once more'
that 'install.sh' 0 sudo "$installer"
connected 'after it' "$desk"
same 'the same device, and only one' "$(device lab desk)" "$first"

part 'killed, stopped and started'
for time in first second; do
    killed=$(agent)
    sudo kill -9 "$killed"
    that "after the $time kill, systemd starts it again" 30 another "$killed"
    connected "after the $time kill" "$desk"
done
sudo systemctl stop meshnet-agent.service
that 'stopped: no card' 5 no_card
that 'stopped: what meshnet says' 0 says 3 status
sudo systemctl start meshnet-agent.service
connected 'started' "$desk"
that 'pause' 0 sudo /usr/local/bin/meshnet pause
that 'paused: no card' 10 no_card
that 'paused: what meshnet says' 0 says 4 status
sudo systemctl restart meshnet-agent.service
connected 'a pause ends with a restart' "$desk"

part 'what gets in'
start_listener
that 'a program listens' 10 nc -z 127.0.0.1 18080
# The visitor asks from the virtual network, and does not care what the space allows.
that 'the space allows ping: only that gets in' 60 visit true ''
ask PATCH /lab '{"members_may":["ping","tcp","udp"]}' >/dev/null
that 'the space allows tcp: the program is reached' 60 visit true 'hello from desk'
ask PATCH /lab '{"members_may":["ping"]}' >/dev/null
that 'the space takes tcp back' 60 visit true ''
kill "$listener"
wait "$listener" 2>/dev/null

part 'an ordinary user'
running=$(agent)
same 'may only look' "$(state .may_change)" false
that 'can read the status' 0 meshnet status
for order in pause leave "join $lab"; do
    # shellcheck disable=SC2086 # these are words
    that "cannot: meshnet ${order%% *}" 0 refused meshnet $order
done
that 'cannot: kill' 0 refused /bin/kill "$running"
that 'cannot: read the spaces' 0 refused cat "$data/spaces.json"
that 'cannot: take the place for commands' 0 refused rm -f /run/meshnet/control.sock
same 'the same service runs on' "$(agent)" "$running"
that 'and nothing has changed' 0 phase connected

part 'removing it'
that 'the keys stay: install.sh --uninstall' 0 sudo "$installer" --uninstall
same 'no agent' "$(agents)" ''
that 'no card' 5 no_card
for place in "$unit" /usr/local/bin/meshnet /usr/local/bin/meshnet-agent; do that "no $place" 0 gone "$place"; done
that 'install.sh without a key' 0 sudo "$installer"
connected 'a new installation needs no key' "$desk"
same 'the same device, and only one' "$(device lab desk)" "$first"
that 'with everything: install.sh --uninstall --forget' 0 sudo "$installer" --uninstall --forget
same 'no agent' "$(agents)" ''
that 'no card' 5 no_card
for place in "$data" "$unit" /run/meshnet /usr/local/bin/meshnet /usr/local/bin/meshnet-agent; do that "no $place" 0 gone "$place"; done
sudo journalctl -u meshnet-agent.service --no-pager >"$logs/agent.txt" 2>&1
same 'nobody has written down the key' "$(grep -lF "${lab#*/}" "$logs"/*.log "$logs"/*.txt)" ''

finish
