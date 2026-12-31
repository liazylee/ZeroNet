#!/bin/bash
# Installs, upgrades and removes MeshNet for real, and looks from outside at what a person would
# rely on. It stops at nothing: it removes the MeshNet of this Mac with its keys, and makes a
# user. Only for computers that are thrown away afterwards. README.md here says how to run it.
#   macos.sh <programs> <MeshNet.pkg> <old package> <broken package> <folder for logs>
# <programs>        has meshnet-agent, meshnet-control, meshnet-relay and examples/visitor
# <old package>     from before there was a service: install.sh and the programs beside it
# <broken package>  a MeshNet.pkg whose meshnet-agent does not work
set -u
[ $# = 5 ] || { sed -n 's/^#   //p' "$0" >&2; exit 2; }
[ "${MESHNET_DISPOSABLE_COMPUTER-}" = yes ] || {
    echo 'This changes the computer for real. Set MESHNET_DISPOSABLE_COMPUTER to "yes" only where nobody needs it afterwards.' >&2
    exit 2
}
[ "$(id -u)" != 0 ] || { echo 'Run this as the user at the screen, who may use sudo without a password.' >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
programs=$(cd "$1" && pwd) package=$2 old=$(cd "$3" && pwd) broken=$4
mkdir -p "$5"
logs=$(cd "$5" && pwd)
data='/Library/Application Support/MeshNet'
plist=/Library/LaunchDaemons/net.meshnet.agent.plist
log=/Library/Logs/MeshNet/agent.log
control=/var/run/meshnet/control.sock
wrong=0
why=''

# ---------------------------------------------------------------- saying how it went

complain() {
    wrong=$((wrong + 1))
    printf 'WRONG  %s\n' "$1"
    printf '%s\n' "$2" | sed 's/^/       /'
    # GitHub shows such a line beside the run.
    printf '::error title=%s::%s\n' "$(printf %s "$1" | tr ':,' '  ')" "$(printf %s "$2" | tr '\n' '|')"
}
# that <what> <seconds> <command>: true within that time, or something is wrong
that() {
    local what=$1 within=$2 start=$SECONDS took
    shift 2
    while :; do
        if why=$("$@" 2>&1); then
            took=$((SECONDS - start))
            [ "$took" -lt 1 ] && echo "ok     $what" || echo "ok     $what, $took s"
            return
        fi
        [ $((SECONDS - start)) -lt "$within" ] || break
        sleep 0.3
    done
    complain "$what" "$why"
}
same() {
    [ "$2" = "$3" ] && echo "ok     $1" || complain "$1" "it is '$2' in place of '$3'"
}
part() { printf '\n== %s (%s s)\n' "$1" "$SECONDS"; }
isnt() { ! "$@"; }
gone() { [ ! -e "$1" ] && [ ! -L "$1" ]; }

# ---------------------------------------------------------------- this Mac

# Not through the link, which the old version may not have.
meshnet() { "$data/meshnet" "$@"; }
says() { # <code> <words for meshnet>
    local code=$1 is=0
    shift
    meshnet "$@" || is=$?
    [ "$is" = "$code" ] || { echo "code $is"; return 1; }
}
state() { meshnet spaces --json | jq -r "$1"; }
phase() { local is; is=$(state .phase); echo "$is"; [ "$is" = "$1" ]; }
# launchd's own answer, not that of a list of processes.
agent() { sudo launchctl print system/net.meshnet.agent 2>/dev/null | sed -n 's/^[[:space:]]pid = //p'; }
agents() { sudo pgrep -f "^$data/meshnet-agent" | tr '\n' ' ' | sed 's/ $//'; }
no_agent() { local found; found=$(agents); echo "$found"; [ -z "$found" ]; }
in_place() { meshnet status --json | tee /dev/stderr | jq -e --arg a "$1" '.device.address == $a' >/dev/null; }
has_card() { ifconfig utun90 && ifconfig utun90 | grep -q "inet $1 "; }
no_card() { ! ifconfig utun90 2>&1 || return 1; }
reaches() { ping -c 1 -t 2 "$1"; }
connected() { # <what> <address> [seconds]
    that "$1: connected" "${3-60}" in_place "$2"
    that "$1: the card is there with $2" 10 has_card "$2"
}
runs() {
    same "$1: one agent, and it is the daemon" "$(agents)" "$(agent)"
    that "$1: it is the new daemon" 0 grep -q '<string>service</string>' "$plist"
    that "$1: nothing is left over" 0 no_leftovers
}
no_leftovers() { local found; found=$(sudo find "$data" "$plist.old" -name '*.old' 2>/dev/null); echo "$found"; [ -z "$found" ]; }
hashes() { shasum -a 256 "$1/meshnet" "$1/meshnet-agent" | cut -c 1-64 | tr '\n' ' '; }
keys() { sudo sh -c "shasum -a 256 '$data/node/'*" | cut -c 1-64 | tr '\n' ' '; }
installs() { sudo installer -pkg "$1" -target / >>"$logs/installer.txt" 2>&1; }

ask() { # <method> <page> [body]
    curl -sS --fail-with-body -X "$1" ${3:+-d "$3"} "http://127.0.0.1:19072$2"
}
device() { ask GET "/$1/devices" | jq -c --arg n "$2" '.devices[] | select(.name == $n) | {id, address, fingerprint, path_id, tunnel_key, state}'; }
visit() { # <ping> <words>
    local found
    found=$(ask POST /visit/desk/18080) || { echo "$found"; return 1; }
    echo "$found"
    [ "$(printf %s "$found" | jq -r '"\(.session) \(.ping) \(.words)"')" = "true $1 $2" ] &&
        { [ -n "$2" ] || [ "$(printf %s "$found" | jq -r .tcp)" = silence ]; }
}

# Somebody else has the place for commands, and hangs up on everybody.
take_place() {
    sudo mkdir -p /var/run/meshnet
    sudo python3 -c '
import os, socket, sys
place = sys.argv[1]
if os.path.exists(place): os.remove(place)
s = socket.socket(socket.AF_UNIX); s.bind(place); s.listen(50); print("ready", flush=True)
while True: s.accept()[0].close()' "$control" >"$logs/other.txt" 2>&1 &
    other=$!
    that 'somebody else has the place for commands' 10 grep -q ready "$logs/other.txt"
}
give_place_back() {
    sudo pkill -f '[A]F_UNIX' # not this command itself
    wait "$other" 2>/dev/null
    sudo rm -f "$control"
}

picture() { screencapture -x "$logs/$1.png" 2>/dev/null || echo "note   no picture of the screen"; }
window() {
    osascript -l JavaScript -e '
        ObjC.import("CoreGraphics");
        const all = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, 0)));
        const ours = all.filter((w) => w.kCGWindowOwnerName === "MeshNet" && w.kCGWindowLayer === 0);
        if (!ours.length) throw new Error("no window. Others: " + all.map((w) => w.kCGWindowOwnerName).join(", "));
        JSON.stringify(ours.map((w) => w.kCGWindowBounds))'
}
app() { pgrep -f '^/Applications/MeshNet.app/Contents/MacOS/MeshNet'; }

clean_up() {
    kill "$server" 2>/dev/null
    pkill -f 'hello from desk'
    pkill -f '^/Applications/MeshNet.app'
    grep MeshNet /var/log/install.log | tail -n 200 >"$logs/install.log"
    sudo log show --last 30m --style compact --predicate 'process == "launchd" AND eventMessage CONTAINS "meshnet"' 2>/dev/null | tail -n 200 >"$logs/launchd.txt"
}
trap clean_up EXIT

# ---------------------------------------------------------------- everything around it

echo "macOS $(sw_vers -productVersion), $(uname -m), $(id -un), at the screen: $(stat -f %Su /dev/console), $(/usr/libexec/ApplicationFirewall/socketfilterfw --getglobalstate)"
ifconfig | awk '/^[a-z]/ { name = $1 } /inet / { print "address: " name, $2 }'
node "$here/server.mjs" "$programs" "$(mktemp -d)/around" "$logs" >"$logs/around.txt" 2>&1 &
server=$!
that 'a server, a relay and other devices run' 60 grep -q ready "$logs/around.txt"
home=$(ask GET /spaces | jq -r .home) lab=$(ask GET /spaces | jq -r .lab)
laptop_home=$(device home laptop | jq -r .address) laptop_lab=$(device lab laptop | jq -r .address)
sudo sysadminctl -addUser trial -password "Mn-$(uuidgen)" >"$logs/user.txt" 2>&1
that 'there is another user' 10 id trial

old_runs() {
    connected "$1" "$address" 90
    that "$1: it reaches another device" 30 reaches "$laptop_home"
    same "$1: the old programs" "$(hashes "$data")" "$(hashes "$old")"
    same "$1: one agent, and it is the daemon" "$(agents)" "$(agent)"
    that "$1: it is the old daemon, and will start with this Mac" 0 grep -q '<string>connect</string>' "$plist"
    that "$1: there is no list of spaces" 0 gone "$data/spaces.json"
    same "$1: the keys" "$(keys)" "$old_keys"
    that "$1: nothing is left over" 0 no_leftovers
}
same_device() {
    same "$1: the same device, and only one" "$(device home desk)" "$old_device"
    same "$1: the same keys" "$(keys)" "$old_keys"
    same "$1: the same space, and no other" "$(state '"\(.space.server) \(.space.name) \(.spaces | length)"')" '127.0.0.1:19070 home 1'
    same "$1: the same name and fingerprint" "$(state '"\(.device.name) \(.device.fingerprint)"')" "desk $(printf %s "$old_device" | jq -r .fingerprint)"
}
nothing_runs() {
    that "$1: no daemon" 0 isnt sudo launchctl print system/net.meshnet.agent
    that "$1: nothing starts with this Mac" 0 gone "$plist"
    same "$1: no agent" "$(agents)" ''
    that "$1: no card" 5 no_card
}
nothing_left() {
    nothing_runs "$1"
    for place in "$data" /Applications/MeshNet.app /usr/local/bin/meshnet /Library/Logs/MeshNet; do
        that "$1: no $place" 0 gone "$place"
    done
    same "$1: macOS remembers no package" "$(pkgutil --pkgs | grep meshnet)" ''
}

# ---------------------------------------------------------------- from the version before

part 'version 0.1.0, as it is out there'
sudo "$old/install.sh" "$home" desk >"$logs/old.txt" 2>&1
same 'its installer' $? 0
shown=$(sed -n 's/^Device fingerprint: //p' "$logs/old.txt")
id=$(ask GET '/home/devices?state=pending' | jq -r '.devices[0].id')
# As an admin does it: with what the new device shows.
that 'the admin approves it' 0 ask POST "/home/devices/$id/approve" "{\"fingerprint\":\"$shown\"}"
old_device=$(device home desk) address=$(printf %s "$old_device" | jq -r .address) old_keys=$(keys)
old_runs '0.1.0'

part 'an upgrade with programs that do not work'
running=$(agent)
that 'the installer says that it failed' 0 isnt installs "$broken"
same 'nobody was interrupted' "$(agent)" "$running"
old_runs 'after it'

part 'an upgrade whose service cannot start'
take_place
that 'the installer says that it failed' 0 isnt installs "$package"
give_place_back
old_runs 'after it'

part 'the upgrade'
that 'the installer' 0 installs "$package"
connected 'after it' "$address"
that 'it reaches another device' 30 reaches "$laptop_home"
runs 'after it'
same_device 'after it'
that 'the command is found' 0 /usr/local/bin/meshnet status

part 'the same installer once more'
that 'the installer' 0 installs "$package"
connected 'after it' "$address"
runs 'after it'
same_device 'after it'

part 'an upgrade while nobody can read the list of spaces'
sudo cp -p "$data/spaces.json" "$data/spaces.good"
echo 'no list' | sudo tee "$data/spaces.json" >/dev/null
that 'the installer' 0 installs "$package"
that 'the service says what is wrong' 10 phase failed
same 'nobody has thrown the list away' "$(sudo cat "$data/spaces.json")" 'no list'
sudo mv "$data/spaces.good" "$data/spaces.json"
connected 'with the good list again' "$address"
same_device 'after it'

part 'an upgrade of the service that fails'
running=$(agent)
that 'programs that do not work: the installer says so' 0 isnt installs "$broken"
same 'nobody was interrupted' "$(agent)" "$running"
runs 'after it'
same_device 'after it'

part 'removing it, and the keys stay'
that 'the uninstaller' 0 sudo "$data/uninstall.sh"
nothing_runs 'after it'
that 'the app is gone' 0 gone /Applications/MeshNet.app
same 'what stays' "$(sudo ls "$data" | tr '\n' ' ')" 'node spaces.json '
that 'the installer' 0 installs "$package"
connected 'a new installation needs no key' "$address"
same_device 'after it'

part 'removing it with everything'
sudo cp "$log" "$logs/agent-upgrade.log"
that 'the uninstaller' 0 sudo "$data/uninstall.sh" --forget
nothing_left 'after it'

# ---------------------------------------------------------------- a first installation

part 'a folder of somebody else'
mkdir -p "$logs/elsewhere"
for how in "mkdir '$data' && chown trial '$data'" "ln -s '$logs/elsewhere' '$data'"; do
    sudo sh -c "$how"
    that "${how%% *}: the installer says that it failed" 0 isnt installs "$package"
    nothing_runs "${how%% *}"
    same "${how%% *}: nothing was put there" "$(ls "$data/")" ''
    sudo sh -c "rmdir '$data' 2>/dev/null || rm '$data'"
    ls -d /Applications/MeshNet.app /Library/Logs/MeshNet 2>/dev/null | sed 's/^/note   it leaves behind: /'
done

part 'a first installation whose service cannot start'
sudo rm -rf /Applications/MeshNet.app /Library/Logs/MeshNet
take_place
that 'the installer says that it failed' 0 isnt installs "$package"
give_place_back
nothing_runs 'after it'

part 'a new installation'
that 'the installer' 0 installs "$package"
that 'it waits for a key' 10 phase no_space
that 'without a card' 0 no_card
# Without sudo: this is the user at the screen.
that 'the key is enough' 0 meshnet join "$lab" --name desk
desk=$(device lab desk | jq -r .address)
connected 'after it' "$desk"
runs 'after it'
that 'it reaches another device' 30 reaches "$laptop_lab"
that 'meshnet diagnose finds nothing' 10 says 0 diagnose
rights() { sudo stat -f '%Su:%Sg %Lp %N' "$@" | sed "s#$data/##"; }
same 'who may do what' "$(rights "$data" "$data/meshnet-agent" "$data/node" "$data/node/path.key" "$data/node/tunnel.key" "$data/spaces.json" "$log" "$plist" | tr '\n' ',')" \
    "root:wheel 755 $data,root:wheel 755 meshnet-agent,root:wheel 700 node,root:wheel 600 node/path.key,root:wheel 600 node/tunnel.key,root:wheel 600 spaces.json,root:wheel 600 $log,root:wheel 644 $plist,"

part 'killed, stopped and started'
for time in first second; do
    killed=$(agent)
    sudo kill -9 "$killed"
    another() { local now; now=$(agent); echo "$now"; [ -n "$now" ] && [ "$now" != "$killed" ]; }
    that "after the $time kill, launchd starts it again" 60 another
    connected "after the $time kill" "$desk"
    runs "after the $time kill"
done
that 'it reaches another device' 30 reaches "$laptop_lab"
sudo launchctl bootout system/net.meshnet.agent
that 'stopped: no agent' 20 no_agent
that 'stopped: no card' 5 no_card
that 'stopped: what meshnet says' 0 says 3 status
sudo launchctl bootstrap system "$plist"
connected 'started' "$desk"

part 'pause and leave'
that 'pause' 0 meshnet pause
that 'paused: no card' 10 no_card
that 'paused: what meshnet says' 0 says 4 status
that 'resume' 0 meshnet resume
connected 'after it' "$desk"
that 'pause again' 0 meshnet pause
sudo launchctl kickstart -k system/net.meshnet.agent
connected 'a pause ends with a restart' "$desk"
that 'leave' 0 meshnet leave
that 'without a space: no card' 10 no_card
that 'without a space: it waits for a key' 0 phase no_space
that 'join again' 0 meshnet join "$lab" --name desk
connected 'after it, with the same address' "$desk"

part 'another space, with other addresses'
meshnet join "$home" --name desk-b >/dev/null 2>&1
waits() { local is; is=$(state .joining.phase); echo "$is"; [ "$is" = waiting ]; }
that 'it waits for the admin' 20 waits
connected 'meanwhile the one in use stays' "$desk"
ask POST "/home/devices/$(device home desk-b | jq -r .id)/approve" "{\"fingerprint\":\"$(state .device.fingerprint)\"}" >/dev/null
connected 'approved, with another address' "$(device home desk-b | jq -r .address)" 30
that 'it reaches the device there' 30 reaches "$laptop_home"
that 'back to the first one' 0 meshnet use lab
connected 'after it' "$desk" 30
that 'it reaches the device there again' 30 reaches "$laptop_lab"
that 'the other one is forgotten' 0 meshnet leave home
connected 'and the one in use stays' "$desk"

part 'what gets in'
python3 -c '
import socket
s = socket.create_server(("0.0.0.0", 18080))
while True:
    c = s.accept()[0]
    try: c.sendall(b"hello from desk")
    except OSError: pass
    c.close()' &
listener=$!
that 'a program listens' 10 nc -z 127.0.0.1 18080
# The visitor asks from the virtual network, and does not care what the space allows.
that 'the space allows ping: only that gets in' 60 visit true ''
ask PATCH /lab '{"members_may":["ping","tcp","udp"]}' >/dev/null
that 'the space allows tcp: the program is reached' 60 visit true 'hello from desk'
ask PATCH /lab '{"members_may":["ping"]}' >/dev/null
that 'the space takes tcp back' 60 visit true ''
kill "$listener"
wait "$listener" 2>/dev/null

part 'another user of this Mac'
as_trial() { sudo -u trial "$@"; }
refused() { local said; said=$("$@" 2>&1) && { echo "it works: $said"; return 1; }; echo "$said"; }
not_allowed() { refused "$@" | tee /dev/stderr | grep -qi 'not allowed\|permission denied\|not permitted\|not privileged\|denied'; }
that 'can look' 0 as_trial "$data/meshnet" spaces
that 'can read the status' 0 as_trial "$data/meshnet" status
same 'and hears that it may only look' "$(as_trial "$data/meshnet" spaces --json | jq .may_change)" false
for order in pause leave "join $lab"; do
    # shellcheck disable=SC2086 # these are words
    that "cannot: meshnet ${order%% *}" 0 not_allowed as_trial "$data/meshnet" $order
done
running=$(agent)
that 'cannot: kill' 0 not_allowed as_trial /bin/kill "$running"
that 'cannot: stop the daemon' 0 refused as_trial launchctl bootout system/net.meshnet.agent
for file in "$data/spaces.json" "$data/node/tunnel.key" "$log"; do that "cannot: read $file" 0 not_allowed as_trial cat "$file"; done
that 'cannot: write beside the programs' 0 not_allowed as_trial touch "$data/x"
that 'cannot: take the place for commands' 0 not_allowed as_trial rm -f "$control"
that 'the user at the screen cannot stop it either' 0 refused launchctl bootout system/net.meshnet.agent
that 'nor take the place for commands' 0 not_allowed rm -f "$control"
that 'nor read the keys' 0 not_allowed cat "$data/node/tunnel.key"
same 'the same daemon runs on' "$(agent)" "$running"
that 'and nothing has changed' 0 phase connected

part 'the window'
open /Applications/MeshNet.app
that 'it opens' 20 app
that 'it is a window' 20 window
echo "note   $why"
sleep 3 # its page asks once a second
picture app-connected
that 'an upgrade while it is open' 0 installs "$package"
connected 'after it' "$desk"
echo "note   the old window: $(app || echo closed)"
pkill -f '^/Applications/MeshNet.app'
sudo launchctl bootout system/net.meshnet.agent
that 'the service is stopped' 20 says 3 status
open /Applications/MeshNet.app
sleep 5 # a script with a mistake is gone by then, and one that waits for a person is not
that 'it lets macOS ask for the password' 0 pgrep -f 'osascript.*launchctl bootstrap system'
picture app-asks
# As if somebody had typed it.
sudo launchctl bootstrap system "$plist"
connected 'after it' "$desk"
sleep 3
picture app-after-start
pkill -f 'osascript.*launchctl bootstrap system'
that 'the window is still there' 0 app

part 'what was written down'
sudo cp "$log" "$logs/agent-new.log"
sudo chown "$(id -u)" "$logs"/*.log
that 'the log says what happened, and when' 0 grep -Eq '^20[0-9]{2}-[0-9]{2}-[0-9]{2}.*the service runs' "$logs/agent-new.log"
grep MeshNet /var/log/install.log >"$logs/install.log"
same 'nobody has written down the key' "$(grep -lF "${lab#*/}" "$logs"/*.log "$logs"/*.txt)" ''

part 'removing the new installation with everything'
that 'the uninstaller' 0 sudo "$data/uninstall.sh" --forget
nothing_left 'after it'
that 'the window is closed' 5 isnt app
ls -la /var/run/meshnet 2>/dev/null | sed 's/^/note   it leaves behind: /'

printf '\n%s wrong, after %s s\n' "$wrong" "$SECONDS"
[ "$wrong" = 0 ] || exit 1
echo 'everything went as expected'
