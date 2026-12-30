#!/usr/bin/env bash
# Asks running agents how they are, while things happen to them:
#
#   laptop 10.1.0.2 --- 10.1.0.1  net: router, STUN, relay  10.2.0.1 --- 10.2.0.2 server
#
#   virtual network 10.77.0.0/24: laptop .2, server .3
#
# Every question is asked by the user "nobody", who has no rights at all.
#
# usage: demo.sh         three situations side by side (about a minute)
#        demo.sh idle    five minutes in which nobody sends anything: any false alarm?
#
# Run as root in the lab. Everything it creates starts with "st9" and is removed at the
# end, also after Ctrl-C.
set -euo pipefail

mode=${1:-story}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
export PATH="$PATH:/root/.cargo/bin"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/target-local-status}"

exec 9>/run/st9-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespaces() {
    local ns try
    for ns in $(ip netns list | awk '/^st9-/ {print $1}'); do
        for try in $(seq 100); do # until they are really gone
            ip netns pids "$ns" | xargs -r kill -9 2>/dev/null && [ -z "$(ip netns pids "$ns")" ] && break
            sleep 0.05
        done
        ip netns delete "$ns" || true
    done
    rm -rf /run/st9-story /run/st9-crowd /run/st9-clash /run/st9-idle
}
clean_up() {
    trap - EXIT
    trap '' INT TERM # An impatient second Ctrl-C must not stop the cleaning.
    local running
    running=$(jobs -p)
    [ -z "$running" ] || kill $running 2>/dev/null || true
    remove_namespaces
    wait 2>/dev/null || true
    rm -rf "$work"
}
umask 077
work=$(mktemp -d /tmp/st9-demo.XXXXXX)
trap clean_up EXIT
trap 'exit 130' INT TERM
remove_namespaces

# ---------------------------------------------------------------- small helpers

# Uptime, not the time of day, which WSL sometimes corrects by seconds.
uptime_ms() { local up; read -r up _ </proc/uptime; echo "${up/./}0"; }
fail() { # Only called inside a situation, so there is something to look at.
    echo "FAILED: $*"
    tail -n 15 "$dir"/*.log
    exit 1
}
# wait_for SECONDS TEXT COMMAND...: until the command's output contains the text. Sets $took.
wait_for() {
    local seconds=$1 text=$2 start
    shift 2
    start=$(uptime_ms)
    # Whether the command itself fails does not matter: diagnose does, if there is a problem.
    until grep -q -- "$text" <<<"$("$@" 2>&1)"; do
        [ $(($(uptime_ms) - start)) -lt $((seconds * 1000)) ] || { "$@" || true; fail "no '$text' after $seconds s from: $*"; }
        sleep 0.1
    done
    took=$(awk -v ms=$(($(uptime_ms) - start)) 'BEGIN {printf "%.1f", ms / 1000}')
}
log() { cat "$dir/$1.log"; }

in_ns() { local ns=$net-$1; shift; ip netns exec "$ns" "$@"; }
pid_of() { # pid_of PROGRAM NAMESPACE. Namespaces do not hide other processes, so no pgrep.
    local pid
    for pid in $(ip netns pids "$net-$2"); do
        [ "$(cat "/proc/$pid/comm" 2>/dev/null)" != "$1" ] || echo "$pid"
    done
}
end() { # end SIGNAL PROGRAM NAMESPACE, and wait until it is gone
    local pid
    pid=$(pid_of "$2" "$3")
    kill "-$1" "$pid"
    while [ -e "/proc/$pid" ]; do sleep 0.02; done
}
nobody=(setpriv --reuid=65534 --regid=65534 --clear-groups --)
# What a person would type on the laptop, without the options.
meshnet() { in_ns laptop "${nobody[@]}" "$work/bin/meshnet" "$@" --socket "$place"; }
show() { echo "nobody@laptop\$ meshnet $1"; { meshnet "$1" || true; } | sed 's/^/    /'; }
# exit_code NUMBER COMMAND...
exit_code() {
    local wanted=$1 code=0
    shift
    "$@" >"$dir/output" 2>&1 || code=$?
    [ "$code" = "$wanted" ] || { cat "$dir/output"; fail "'$*' ended with $code, not $wanted"; }
}
# from_status PYTHON_EXPRESSION, with s as the document
from_status() { meshnet status --json | python3 -c "import json, sys; s = json.load(sys.stdin); print($1)"; }

connect() { # connect NS_1 DEVICE_1 ADDRESS_1 NS_2 DEVICE_2 ADDRESS_2: a cable
    ip -n "$1" link add "$2" type veth peer name "$5" netns "$4"
    ip -n "$1" address add "$3/24" dev "$2"
    ip -n "$4" address add "$6/24" dev "$5"
    ip -n "$1" link set "$2" up
    ip -n "$4" link set "$5" up
}
direct() { # direct works | is_cut: UDP between the two devices
    in_ns net nft delete table inet st9cut 2>/dev/null || true
    [ "$1" = works ] || in_ns net nft 'table inet st9cut {
        chain forward { type filter hook forward priority 0; meta l4proto udp drop; }; }'
}

make_internet() { # make_internet NAME
    net=st9-$1 dir=$work/$1 place=/run/st9-$1/agent.sock
    mkdir "$dir"
    local ns
    for ns in laptop net server; do
        ip netns add "$net-$ns"
        ip -n "$net-$ns" link set lo up
    done
    connect "$net-laptop" st9eth 10.1.0.2 "$net-net" st9a 10.1.0.1
    connect "$net-server" st9eth 10.2.0.2 "$net-net" st9b 10.2.0.1
    ip -n "$net-laptop" route add default via 10.1.0.1
    ip -n "$net-server" route add default via 10.2.0.1
    in_ns net sysctl -qw net.ipv4.ip_forward=1
    local device
    for device in laptop server; do
        "$work/bin/meshnet-agent" keygen "$dir/$device" >"$dir/$device.public" 2>/dev/null
    done
    "$work/bin/meshnet-relay" new-certificate "$dir/relay-tls" >"$dir/relay-tls.entry" 2>/dev/null
    write_config laptop 1 2
    write_config server 2 3
    peer server 2 3 >>"$dir/laptop/agent.toml"
    peer laptop 1 2 >>"$dir/server/agent.toml"
    rule laptop laptop server
    rule server laptop server
}
write_config() { # write_config NAME ID LAST_NUMBER_OF_ADDRESS
    cat >"$dir/$1/agent.toml" <<END
[device]
name = "$1"
id = $2
address = "10.77.0.$3"
network = "10.77.0.0/24"
tunnel_key_file = "tunnel.key"
path_key_file = "path.key"

[connection]
listen = "0.0.0.0:41000"
stun_server = "10.1.0.1:3478"
relay = { address = "10.1.0.1:8080", name = "lab-relay", $(cat "$dir/relay-tls.entry") }
END
}
peer() {
    printf '\n[[peers]]\nname = "%s"\nid = %s\naddress = "10.77.0.%s"\n' "$1" "$2" "$3"
    cat "$dir/$1.public"
}
rule() { # rule WHOSE_CONFIG SOURCE DESTINATION: may ping
    printf '\n[[rules]]\nsource = "%s"\ndestination = "%s"\nservice = "ping"\n' "$2" "$3" >>"$dir/$1/agent.toml"
}
start_relay() {
    local pair
    pair=$(awk -F'"' '/path_id/ {print $2}' "$dir/laptop.public" "$dir/server.public" | paste -sd:)
    in_ns net "$work/bin/meshnet-relay" --tls "$dir/relay-tls" --stun 10.1.0.1:3478 --name lab-relay \
        --allow "$pair" >"$dir/relay.log" 2>&1 &
    wait_for 5 '^relay = ' log relay
}
start_agent() { # start_agent NAME SOCKET
    in_ns "$1" "$work/bin/meshnet-agent" run "$dir/$1/agent.toml" --socket "$2" >"$dir/$1.log" 2>&1 &
    wait_for 5 'ready:' log "$1"
}
ping_server() { in_ns laptop ping -q "$@" 10.77.0.3; }

# --------------------------------------------------------------- the situations

story() {
    make_internet story
    rule server server laptop # The laptop never agreed to this one.
    direct is_cut
    start_relay
    start_agent server "$dir/server/agent.sock"
    start_agent laptop "$place"
    # The kernel counts too: every IPv4 packet that programs send into the card.
    in_ns laptop nft 'table inet st9count { counter sent { }
        chain output { type filter hook output priority 0; oifname meshnet0 meta nfproto ipv4 counter name sent; }; }'

    echo '--- 1. Direct UDP is blocked'
    wait_for 10 'relay .* old' meshnet peers
    show status
    show peers

    echo '--- 2. Direct UDP works'
    direct works
    wait_for 40 'direct 10.2.0.2:41000' meshnet peers
    ping_server -c 50 -i 0.02 -s 1000 | sed -n 's/^rtt/ping says: &/p'
    local kernel
    kernel=$(in_ns laptop nft list counter inet st9count sent | awk '/packets/ {print $2, $4}')
    wait_for 3 "^$kernel\$" from_status "s['peers'][0]['sent']['packets'], s['peers'][0]['sent']['bytes']"
    show peers
    echo "packets and bytes sent, according to the agent and to the kernel: $kernel"

    echo '--- 3. The direct path is cut'
    direct is_cut
    wait_for 5 '^server .* relay ' meshnet peers
    echo "after $took s:"
    show peers

    echo '--- 4. The server gave itself permission to ping the laptop'
    in_ns server ping -q -c 3 -i 0.2 -W 1 10.77.0.2 >"$dir/ping" || true
    grep -q '100% packet loss' "$dir/ping" || fail 'the laptop should have refused'
    wait_for 3 '3 packets from peers refused' meshnet diagnose
    show diagnose
    exit_code 0 meshnet diagnose

    echo '--- 5. What an ordinary user cannot do'
    ls -ld "$(dirname "$place")" "$place" | awk '{print "   ", $1, $3, $NF}'
    ! "${nobody[@]}" rm -f "$place" 2>"$dir/rm" || fail 'nobody removed the socket'
    ! "${nobody[@]}" touch "$(dirname "$place")/other" 2>"$dir/touch" || fail 'nobody made a file there'
    sed 's/^/    /' "$dir/rm" "$dir/touch"
    "${nobody[@]}" python3 "$work/bin/crowd.py" "$place" say '{"command": "stop"}' >"$dir/answer"
    grep -q '"version": 1' "$dir/answer" || fail 'no document'
    exit_code 0 meshnet status
    echo '    "stop" said to the agent: it sent its document, and runs on'

    echo '--- 6. The server disappears (kill -9)'
    end KILL meshnet-agent server
    wait_for 30 'no answer' meshnet peers
    echo "after $took s:"
    show peers
    show diagnose
    exit_code 1 meshnet diagnose
}

crowd() {
    make_internet crowd
    start_relay
    start_agent laptop "$place"
    local first
    first=$(pid_of meshnet-agent laptop)
    echo '--- 1. A second agent is told to answer at the same place'
    start_agent server "$place"
    wait_for 5 'will not work' log server
    grep 'will not work' "$dir/server.log"
    wait_for 40 'direct' meshnet peers
    [ "$(from_status "s['device']['name']")" = laptop ] || fail 'the wrong agent answers'
    ping_server -c 3 -i 0.2 | grep -q ' 0% packet loss' || fail 'the second agent does not work'
    echo 'The first still answers there, and the second carries traffic without answering.'

    echo '--- 2. One client that never reads, and 100 at once, again and again'
    local quiet busy files_before files_after
    files_before=$(ls "/proc/$first/fd" | wc -l)
    ping_server -c 1000 -i 0.005 >"$dir/quiet"
    "${nobody[@]}" python3 "$work/bin/crowd.py" "$place" 6 >"$dir/clients" &
    local clients=$!
    ping_server -c 1000 -i 0.005 >"$dir/busy"
    kill -0 "$clients" 2>/dev/null || fail 'the crowd left before the ping ended'
    wait "$clients" || fail 'some clients got no answer'
    quiet=$(tail -n 1 "$dir/quiet") busy=$(tail -n 1 "$dir/busy")
    echo "clients: $(cat "$dir/clients")"
    echo "ping without them: $(grep -o '[0-9.]*% packet loss' "$dir/quiet"), $quiet"
    echo "ping meanwhile:    $(grep -o '[0-9.]*% packet loss' "$dir/busy"), $busy"
    grep -q ' 0% packet loss' "$dir/busy" || fail 'packets were lost'
    awk '{split($1, a, "="); split($2, c, "="); exit !(a[2] == c[2])}' <(cut -d' ' -f2,3 "$dir/clients") || fail 'incomplete answers'
    wait_for 5 "^$files_before\$" sh -c "ls /proc/$first/fd | wc -l"
    echo "open files of the agent before: $files_before, after: $files_before"

    echo '--- 3. The first agent is killed with kill -9 and started again'
    end KILL meshnet-agent laptop
    [ -S "$place" ] || fail 'the socket should have been left behind'
    exit_code 3 meshnet status
    sed 's/^/    /' "$dir/output"
    exit_code 3 meshnet diagnose
    start_agent laptop "$place"
    exit_code 0 meshnet status
    echo '    the abandoned socket was replaced, and the new agent answers'
    end TERM meshnet-agent laptop
    [ ! -e "$place" ] || fail 'the socket is still there'
    echo '    stopped properly, it takes its socket with it'
}

clash() {
    make_internet clash
    # Like a route to a company that uses all these addresses.
    ip -n "$net-laptop" route add 10.77.0.0/16 via 10.1.0.1
    start_relay
    start_agent server "$dir/server/agent.sock"
    start_agent laptop "$place"
    echo '--- 1. A company network contains our addresses, already before the start'
    head -n 2 "$dir/laptop.log"
    wait_for 40 'direct' meshnet peers
    exit_code 0 meshnet diagnose

    echo '--- 2. While running, the laptop joins a network inside our addresses'
    ip -n "$net-laptop" link add st9wifi type dummy
    ip -n "$net-laptop" link set st9wifi up
    ip -n "$net-laptop" address add 10.77.0.65/26 dev st9wifi
    wait_for 60 '10.77.0.64/26' log laptop
    echo "after $took s: $(grep '10.77.0.64/26' "$dir/laptop.log")"
    echo "the kernel says: $(ip -n "$net-laptop" route get 10.77.0.66 | head -n 1)"
    wait_for 3 'PROBLEM  addresses' meshnet diagnose # The document is up to a second old.
    exit_code 1 meshnet diagnose
    grep -A1 PROBLEM "$dir/output" | sed 's/^/    /'
    ping_server -c 3 -i 0.2 | grep -q ' 0% packet loss' || fail 'the server is not in that part'

    echo '--- 3. It leaves again, and the relay stops'
    ip -n "$net-laptop" link delete st9wifi
    end TERM meshnet-relay net
    wait_for 60 'is over' log laptop
    echo "after $took s: $(grep 'is over' "$dir/laptop.log")"
    wait_for 20 'nothing answers there' meshnet diagnose
    wait_for 3 '^1 problem found' meshnet diagnose
    exit_code 1 meshnet diagnose
    grep -A1 PROBLEM "$dir/output" | sed 's/^/    /'
    grep '10.77.0' "$dir/laptop.log" | grep -c 'address clash:' | grep -qx 2 || fail 'each clash should be said once'
}

# --------------------------------------------------------------- the slow extra

idle() {
    make_internet idle
    start_relay
    start_agent server "$dir/server/agent.sock"
    start_agent laptop "$place"
    wait_for 40 'direct' meshnet peers
    local end asked=0 missing longest=0 gaps=0 before=0
    end=$(($(uptime_ms) + 300000))
    while [ "$(uptime_ms)" -lt "$end" ]; do
        exit_code 0 meshnet diagnose
        missing=$(from_status "s['peers'][0]['session'].get('for_seconds', 0)")
        [ "$missing" -le "$longest" ] || longest=$missing
        [ "$missing" -eq 0 ] || [ "$before" -ne 0 ] || gaps=$((gaps + 1))
        before=$missing asked=$((asked + 1))
        sleep 0.5
    done
    echo "asked $asked times in five minutes: never a problem"
    echo "times without a session: $gaps, the longest for $longest s"
    [ "$gaps" -ge 1 ] || fail 'the session never ended, so this proves nothing'
}

# ------------------------------------------------------------------------ main

case "$mode" in
    story) jobs_to_run=(story crowd clash) ;;
    idle) jobs_to_run=(idle) ;;
    *) echo "usage: demo.sh [idle]"; exit 2 ;;
esac
echo 'building...'
cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-agent -p meshnet-relay -p meshnet-cli
# Where "nobody" can reach them. Keys and logs stay in folders that only root can open.
chmod 711 "$work"
mkdir "$work/bin"
cp "$CARGO_TARGET_DIR/debug/"{meshnet,meshnet-agent,meshnet-relay} "$here/crowd.py" "$work/bin"
chmod -R a+rX "$work/bin"

declare -A titles=(
    [story]='Relay, direct, a cut, a refusal, and a server that disappears'
    [crowd]='Two agents, many clients, and kill -9'
    [clash]='Address clashes, and a relay that stops'
    [idle]='Nobody sends anything'
)
echo "running: ${jobs_to_run[*]} ..."
start=$(uptime_ms)
declare -A job
for name in "${jobs_to_run[@]}"; do
    # They must not inherit the lock.
    $name >"$work/$name.txt" 2>&1 9>&- &
    job[$name]=$!
done
failed=0
for name in "${jobs_to_run[@]}"; do
    result=PASS
    wait "${job[$name]}" || result=FAIL failed=1
    printf '\n=== %s\n' "${titles[$name]}"
    cat "$work/$name.txt"
    echo "RESULT: $result"
done
echo "done after $((($(uptime_ms) - start) / 1000)) s"
exit "$failed"
