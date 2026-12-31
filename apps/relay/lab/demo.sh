#!/usr/bin/env bash
# What somebody on the way to the relay can see and do, with and without TLS:
#
#   laptop ------ attacker's router ------ internet (relay) ------ server
#   10.1.0.2    10.1.0.1  203.0.113.2    203.0.113.1  192.0.2.1    192.0.2.2
#
# The attacker records everything that passes, and in some situations plays the relay.
# Real agents, a real relay, tcpdump, and an attacker written in Python that shares no
# code with MeshNet. Seven situations run side by side, each on its own little internet.
#
# usage: demo.sh      (about half a minute)
#
# Run as root in the lab (tests/network-lab/run.sh relay). Everything it creates starts with
# "rt8" and is removed at the end, also after Ctrl-C.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh relay"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh relay instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"

exec 9>/run/rt8-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespaces() {
    local ns try
    for ns in $(ip netns list | awk '/^rt8-/ {print $1}'); do
        for try in $(seq 100); do # until they are really gone
            ip netns pids "$ns" | xargs -r kill -9 2>/dev/null && [ -z "$(ip netns pids "$ns")" ] && break
            sleep 0.05
        done
        ip netns delete "$ns" || true
    done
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
work=$(mktemp -d /tmp/rt8-demo.XXXXXX)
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
# wait_for SECONDS TEXT FILE
wait_for() {
    local end=$(($(uptime_ms) + $1 * 1000))
    until grep -q -- "$2" "$3" 2>/dev/null; do
        [ "$(uptime_ms)" -lt "$end" ] || fail "no '$2' in $(basename "$3") after $1 s"
        sleep 0.05
    done
}
field() { grep -o "$1=[^ ]*" "$2" | cut -d= -f2; } # field NAME FILE
at_least() { [ "$1" -ge "$2" ] || fail "$3: $1, wanted at least $2"; }
exactly() { [ "$1" -eq "$2" ] || fail "$3: $1, wanted $2"; }

# --------------------------------------------------------- building an internet

# connect NS_1 DEVICE_1 ADDRESS_1 NS_2 DEVICE_2 ADDRESS_2: a cable.
connect() {
    ip -n "$1" link add "$2" type veth peer name "$5" netns "$4"
    ip -n "$1" address add "$3/24" dev "$2"
    ip -n "$4" address add "$6/24" dev "$5"
    ip -n "$1" link set "$2" up
    ip -n "$4" link set "$5" up
}

# The functions below work on one internet: $net is its prefix, $dir its files.
in_ns() { local ns=$net-$1; shift; ip netns exec "$ns" "$@"; }
# signal SIGNAL PROGRAM NAMESPACE. Not pkill, which would also hit the situations next door.
signal() {
    local pid
    for pid in $(ip netns pids "$net-$3"); do
        [ "$(cat "/proc/$pid/comm" 2>/dev/null)" != "$2" ] || kill "-$1" "$pid"
    done
}

make_internet() { # make_internet NAME
    net=rt8-$1 dir=$work/$1
    mkdir "$dir"
    local ns
    for ns in laptop router net server; do
        ip netns add "$net-$ns"
        ip netns exec "$net-$ns" sysctl -qw net.ipv4.ip_forward=0 # or it does what this computer does
        ip -n "$net-$ns" link set lo up
    done
    connect "$net-laptop" rt8eth 10.1.0.2 "$net-router" rt8lan 10.1.0.1
    connect "$net-router" rt8wan 203.0.113.2 "$net-net" rt8a 203.0.113.1
    connect "$net-server" rt8eth 192.0.2.2 "$net-net" rt8b 192.0.2.1
    ip -n "$net-laptop" route add default via 10.1.0.1
    ip -n "$net-router" route add default via 203.0.113.1
    ip -n "$net-server" route add default via 192.0.2.1
    ip -n "$net-net" route add 10.1.0.0/24 via 203.0.113.2
    in_ns router sysctl -qw net.ipv4.ip_forward=1
    in_ns net sysctl -qw net.ipv4.ip_forward=1
    # No direct path, so that everything has to use the relay.
    in_ns router nft 'table inet rt8 {
        chain forward { type filter hook forward priority filter; meta l4proto udp drop; }
    }'

    # Certificates and keys, as a person would make them.
    "$relay" new-certificate "$dir/relay" >"$dir/relay.entry" 2>/dev/null
    "$relay" new-certificate "$dir/attacker" >"$dir/attacker.entry" 2>/dev/null
    local device
    for device in laptop server; do
        "$agent" keygen "$dir/$device" >"$dir/$device.public" 2>/dev/null
    done
    id_laptop=$(awk -F'"' '/path_id/ {print $2}' "$dir/laptop.public")
    id_server=$(awk -F'"' '/path_id/ {print $2}' "$dir/server.public")
}
# write_config NAME ID LAST_NUMBER_OF_ADDRESS TLS_ENTRY, and the same three of the other one
write_config() {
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
relay = { address = "203.0.113.1:8080", name = "lab-relay", $4 }

[[peers]]
name = "$5"
id = $6
address = "10.77.0.$7"
$(cat "$dir/$5.public")

[[rules]]
source = "laptop"
destination = "server"
service = "ping"
END
}
configs() { # configs TLS_ENTRY_OF_LAPTOP TLS_ENTRY_OF_SERVER
    write_config laptop 1 2 "$1" server 2 3
    write_config server 2 3 "$2" laptop 1 2
}
start_relay() { # start_relay --no-tls | --tls FOLDER
    in_ns net "$relay" "$@" --stun 203.0.113.1:3478 --name lab-relay \
        --allow "$id_laptop:$id_server" >"$dir/relay.log" 2>&1 &
    wait_for 5 '^relay = ' "$dir/relay.log"
}
start_agent() {
    in_ns "$1" "$agent" run "$dir/$1/agent.toml" --socket "$dir/$1/agent.sock" >"$dir/$1.log" 2>&1 &
    wait_for 5 'ready:' "$dir/$1.log"
}
stop_agent() {
    signal TERM meshnet-agent "$1"
    wait_for 5 'stopped' "$dir/$1.log"
}
ping_server() { # ping_server COUNT
    in_ns laptop ping -c "$1" -i 0.2 -W 2 10.77.0.3 >"$dir/ping" || { cat "$dir/ping"; fail 'ping'; }
    grep -q ' 0% packet loss' "$dir/ping" || fail 'ping lost packets'
    grep 'packets transmitted' "$dir/ping" | sed 's/^/laptop pings server: /'
}
relayed_frames() { # by the relay's own count: every two seconds, new totals of what has changed
    sleep 2.2
    awk '/ -> / {sum += $4 - last[$1 $3]; last[$1 $3] = $4} END {print sum + 0}' "$dir/relay.log"
}

# --------------------------------------------------------------- only listening

# listen TLS_ENTRY RELAY_OPTION...
listen() {
    local entry=$1
    shift
    configs "$entry" "$entry"
    in_ns router tcpdump -Z root -U -n -s 0 -i rt8lan -w "$dir/way.pcap" 2>"$dir/way.txt" &
    wait_for 5 'listening on' "$dir/way.txt"
    start_relay "$@"
    start_agent server
    start_agent laptop
    wait_for 15 'path is relay' "$dir/laptop.log"
    wait_for 15 'session ready' "$dir/laptop.log"
    ping_server 10
    at_least "$(relayed_frames)" 20 'frames that the relay carried'
    signal INT tcpdump router
    wait_for 5 'dropped by kernel' "$dir/way.txt"
    grep -q '^0 packets dropped by kernel' "$dir/way.txt" || fail 'the capture is incomplete'
    python3 "$here/attacker.py" search "$dir/way.pcap" "$id_laptop" "$id_server" >"$dir/found"
    echo "the attacker recorded $(field tcp_bytes "$dir/found") bytes of the connection to the relay."
    echo "ids in it: the laptop's $(field tcp_id1 "$dir/found") times, the server's $(field tcp_id2 "$dir/found") times"
    at_least "$(field tcp_bytes "$dir/found")" 3000 'bytes recorded'
}
plain() {
    make_internet plain
    listen 'tls = "none"' --no-tls
    grep -A1 warning "$dir/laptop.log" | sed 's/^/the laptop said: /'
    at_least "$(field tcp_id1 "$dir/found")" 1 "the laptop's id"
    at_least "$(field tcp_id2 "$dir/found")" 20 "the server's id"
}
tls() {
    make_internet tls
    listen "$(cat "$dir/relay.entry")" --tls "$dir/relay"
    exactly "$(field tcp_id1 "$dir/found")" 0 "the laptop's id"
    exactly "$(field tcp_id2 "$dir/found")" 0 "the server's id"
    echo "but outside that connection, in the laptop's attempts to reach the server directly,"
    echo "the laptop's id was there $(field udp_id1 "$dir/found") times, in $(field udp_bytes "$dir/found") bytes of UDP"
}

# ------------------------------------------------------------ playing the relay

# intercept TLS_ENTRY_OF_LAPTOP TLS_ENTRY_OF_SERVER RELAY_OPTION...
intercept() {
    configs "$1" "$2"
    shift 2
    in_ns router nft 'table inet rt8nat {
        chain prerouting {
            type nat hook prerouting priority dstnat;
            iifname "rt8lan" tcp dport 8080 redirect to :9090;
        }
    }'
    in_ns router python3 "$here/attacker.py" intercept 9090 203.0.113.1:8080 \
        "$dir/attacker/tls.crt" "$dir/attacker/tls.key" "$dir/report" >"$dir/attacker.log" 2>&1 &
    wait_for 5 listening "$dir/report"
    start_relay "$@"
    start_agent server
    wait_for 5 'relay: connected' "$dir/server.log"
    start_agent laptop
}
summary() {
    python3 "$here/attacker.py" heard "$dir/report" "$id_laptop" "$id_server" >"$dir/heard"
    echo "the attacker, playing the relay: $(field accepted "$dir/heard") connections accepted by the laptop, $(field refused "$dir/heard") refused."
    echo "read from the laptop: $(field device_bytes "$dir/heard") bytes, with its id $(field device_id1 "$dir/heard") times and the server's $(field device_id2 "$dir/heard") times"
}
impostor() {
    make_internet impostor
    intercept "$(cat "$dir/relay.entry")" "$(cat "$dir/relay.entry")" --tls "$dir/relay"
    wait_for 15 'still not connected' "$dir/laptop.log"
    echo "the laptop says:"
    grep 'relay:' "$dir/laptop.log" | fold -s -w 100
    summary
    awk '/refused/ {print "the attacker'"'"'s TLS library says: " $0}' "$dir/report" | sort | uniq -c | sort -rn | head -n 1 | sed 's/^ *[0-9]* //'
    exactly "$(field accepted "$dir/heard")" 0 'accepted connections'
    exactly "$(field device_bytes "$dir/heard")" 0 'bytes read'
    at_least "$(field refused "$dir/heard")" 2 'refused connections'
    ! grep -q 'relay: connected' "$dir/laptop.log" || fail 'the laptop logged in'
}
fooled() {
    make_internet fooled
    intercept "$(cat "$dir/attacker.entry")" "$(cat "$dir/relay.entry")" --tls "$dir/relay"
    wait_for 15 'path is relay' "$dir/laptop.log"
    summary
    at_least "$(field device_id1 "$dir/heard")" 1 "the laptop's id"
    at_least "$(field device_id2 "$dir/heard")" 1 "the server's id"
}
naked() {
    make_internet naked
    intercept 'tls = "none"' 'tls = "none"' --no-tls
    wait_for 15 'path is relay' "$dir/laptop.log"
    summary
    at_least "$(field device_id1 "$dir/heard")" 1 "the laptop's id"
    at_least "$(field device_id2 "$dir/heard")" 1 "the server's id"
}

# ----------------------------------------------------- a new certificate, no pause

shown_certificate() { # what a program that is not ours gets to see
    in_ns laptop openssl s_client -connect 203.0.113.1:8080 </dev/null 2>/dev/null |
        openssl x509 -outform der | sha256sum | cut -c1-64
}
change() {
    make_internet change
    local old new
    "$relay" new-certificate "$dir/next" >"$dir/next.entry" 2>/dev/null
    old=$(cut -d'"' -f2 "$dir/relay.entry") new=$(cut -d'"' -f2 "$dir/next.entry")
    # Somebody forgot to tell the server about the new certificate.
    configs "tls = [\"$old\", \"$new\"]" "tls = [\"$old\"]"
    start_relay --tls "$dir/relay"
    start_agent server
    start_agent laptop
    wait_for 15 'path is relay' "$dir/laptop.log"
    wait_for 15 'session ready' "$dir/laptop.log"
    [ "sha256:$(shown_certificate)" = "$old" ] || fail 'openssl sees another certificate'
    ping_server 25 &
    local ping_job=$!
    sleep 1
    cp "$dir/next/tls.crt" "$dir/next/tls.key" "$dir/relay/"
    wait_for 5 "new connections now get the certificate $new" "$dir/relay.log"
    [ "sha256:$(shown_certificate)" = "$new" ] || fail 'openssl does not see the new certificate'
    echo "openssl, a program that is not ours, was shown the old certificate before and the new one after"
    wait "$ping_job" || exit 1
    exactly "$(grep -c 'relay: ' "$dir/laptop.log")" 1 'lines about the relay' # connected, once
    echo "neither device lost its connection"

    stop_agent laptop
    start_agent laptop
    wait_for 5 'relay: connected' "$dir/laptop.log"
    echo "restarted laptop, which knows both certificates: $(grep -o 'relay: .*' "$dir/laptop.log")"
    stop_agent server
    start_agent server
    wait_for 15 'relay: still not connected.*not in `tls`' "$dir/server.log"
    echo "restarted server, which knows only the old one: $(grep -o 'relay: still.*tls`' "$dir/server.log")"
}

# -------------------------------------------------- one trouble must not hide another

replaced() {
    make_internet replaced
    configs "$(cat "$dir/relay.entry")" "$(cat "$dir/relay.entry")"
    start_relay --tls "$dir/relay"
    start_agent laptop
    wait_for 5 'relay: connected' "$dir/laptop.log"
    signal TERM meshnet-relay net
    wait_for 15 'relay: still not connected' "$dir/laptop.log"
    # The pause between two attempts has grown by now.
    start_relay --tls "$dir/attacker"
    wait_for 30 'not in `tls`' "$dir/laptop.log"
    echo "everything the laptop said about the relay:"
    grep 'relay: ' "$dir/laptop.log" | cut -c1-118
    exactly "$(grep -c 'relay: ' "$dir/laptop.log")" 4 'lines about the relay'
}

# ------------------------------------------------------------------------ main

echo "building..."
[ -n "${MESHNET_BUILT:-}" ] || cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-agent -p meshnet-relay
agent=$CARGO_TARGET_DIR/debug/meshnet-agent relay=$CARGO_TARGET_DIR/debug/meshnet-relay
declare -A titles=(
    [plain]='1. Without TLS, somebody listens'
    [tls]='2. With TLS, the same listener'
    [naked]='3. Without TLS, the attacker plays the relay'
    [impostor]='4. With TLS, the attacker plays the relay, with a certificate of its own'
    [fooled]='5. The same, but the laptop was given the fingerprint of the attacker'
    [change]='6. The relay gets a new certificate while it is in use'
    [replaced]='7. The relay stops, and later something else is at its address'
)
situations=(plain tls naked impostor fooled change replaced)
echo "running ${#situations[@]} situations at once, about half a minute..."
declare -A job
for name in "${situations[@]}"; do
    # They must not inherit the lock.
    $name >"$work/$name.txt" 2>&1 9>&- &
    job[$name]=$!
done
failed=0
for name in "${situations[@]}"; do
    result=PASS
    wait "${job[$name]}" || result=FAIL failed=1
    printf '\n=== %s\n' "${titles[$name]}"
    cat "$work/$name.txt"
    [ $result = PASS ] || echo "FAILED"
done
echo
[ $failed = 0 ] && echo "RESULT: PASS" || echo "RESULT: FAIL"
exit "$failed"
