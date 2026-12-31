#!/usr/bin/env bash
# Real agents, real virtual cards, ordinary programs, on a simulated internet:
#
#   laptop --- router a --- internet (STUN + relay) --- router b --- server
#   10.1.0.2   203.0.113.2      .1   |   .1     198.51.100.2      10.2.0.2
#                                  guest 192.0.2.2
#
#   virtual network 10.77.0.0/24: laptop .2, server .3, guest .4
#
# usage: demo.sh          the main story, a cut, packet loss, and others that hold it up,
#                         side by side (about a minute)
#        demo.sh outage   everything unreachable for two minutes (three to five minutes)
#        demo.sh speed    throughput of a release build, with and without TLS to the relay
#                         (about a minute)
#
# Run as root in the lab (tests/network-lab/run.sh agent). Everything it creates starts with
# "ag5" and is removed at the end, also after Ctrl-C.
set -euo pipefail

mode=${1:-story}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh agent"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh agent instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"
marker='MESHNET-SECRET!!' # 16 bytes, the most that ping can repeat

exec 9>/run/ag5-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespaces() {
    local ns try
    for ns in $(ip netns list | awk '/^ag5-/ {print $1}'); do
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
work=$(mktemp -d /tmp/ag5-demo.XXXXXX)
trap clean_up EXIT
trap 'exit 130' INT TERM
remove_namespaces

# ---------------------------------------------------------------- small helpers

# Uptime, not the time of day: WSL sometimes corrects the latter by seconds, which also
# upsets bash's own SECONDS.
uptime_ms() { local up; read -r up _ </proc/uptime; echo "${up/./}0"; }
started=$(cut -d' ' -f1 /proc/uptime)
say() { awk -v s="$started" -v t="$*" '{printf "[%6.2fs] %s\n", $1 - s, t}' /proc/uptime; }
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
at_most() { [ "$1" -le "$2" ] || fail "$3: $1, wanted at most $2"; }

# --------------------------------------------------------- building an internet

# connect NS_1 DEVICE_1 ADDRESS_1 NS_2 DEVICE_2 ADDRESS_2: a cable.
connect() {
    ip -n "$1" link add "$2" type veth peer name "$5" netns "$4"
    ip -n "$1" address add "$3/24" dev "$2"
    ip -n "$4" address add "$6/24" dev "$5"
    ip -n "$1" link set "$2" up
    ip -n "$4" link set "$5" up
}

# A home router: lets answers in, and drops everything uninvited.
router() {
    ip netns exec "$1" sysctl -qw net.ipv4.ip_forward=1
    ip netns exec "$1" nft -f - <<'EOF'
table inet ag5 {
    chain input {
        type filter hook input priority filter; policy drop;
        ct state established,related accept
        iifname "ag5lan" accept
    }
    chain forward {
        type filter hook forward priority filter; policy drop;
        ct state established,related accept
        iifname "ag5lan" oifname "ag5wan" accept
    }
    chain postrouting {
        type nat hook postrouting priority srcnat;
        oifname "ag5wan" masquerade
    }
}
EOF
}

# The functions below work on one internet: $net is its prefix, $dir its files.
in_ns() { local ns=$net-$1; shift; ip netns exec "$ns" "$@"; }

# signal SIGNAL PROGRAM NAMESPACE. Not pkill: namespaces do not hide other processes, so
# it would also hit the agents of the situations running next door.
signal() {
    local pid
    for pid in $(ip netns pids "$net-$3"); do
        [ "$(cat "/proc/$pid/comm" 2>/dev/null)" != "$2" ] || kill "-$1" "$pid"
    done
}

direct() { # direct works | is cut | loses PERCENT
    in_ns net nft delete table inet ag5cut 2>/dev/null || true
    local rule
    case "$1" in
        works) return ;;
        is) rule='meta l4proto udp drop' ;;
        loses) rule="meta l4proto udp numgen random mod 100 < $2 counter drop" ;;
    esac
    in_ns net nft "table inet ag5cut { chain forward { type filter hook forward priority filter; $rule; }; }"
}
# Bytes of UDP that crossed the internet from router to router, and of data the relay
# says it carried. Every two seconds the relay reports the new totals of what has changed.
direct_bytes() { in_ns net nft list counter inet ag5count direct | awk '/bytes/ {print $4}'; }
relay_bytes() {
    sleep 2.2
    awk '/ -> / {sum += $6 - last[$1 $3]; last[$1 $3] = $6} END {print sum + 0}' "$dir/relay.log"
}

make_internet() { # make_internet NAME
    net=ag5-$1 dir=$work/$1
    mkdir "$dir"
    local ns
    for ns in laptop ra net rb server guest; do
        ip netns add "$net-$ns"
        ip netns exec "$net-$ns" sysctl -qw net.ipv4.ip_forward=0 # or it does what this computer does
        ip -n "$net-$ns" link set lo up
    done
    connect "$net-laptop" ag5eth 10.1.0.2 "$net-ra" ag5lan 10.1.0.1
    connect "$net-server" ag5eth 10.2.0.2 "$net-rb" ag5lan 10.2.0.1
    connect "$net-ra" ag5wan 203.0.113.2 "$net-net" ag5a 203.0.113.1
    connect "$net-rb" ag5wan 198.51.100.2 "$net-net" ag5b 198.51.100.1
    connect "$net-guest" ag5eth 192.0.2.2 "$net-net" ag5c 192.0.2.1
    ip -n "$net-laptop" route add default via 10.1.0.1
    ip -n "$net-server" route add default via 10.2.0.1
    ip -n "$net-ra" route add default via 203.0.113.1
    ip -n "$net-rb" route add default via 198.51.100.1
    ip -n "$net-guest" route add default via 192.0.2.1
    router "$net-ra"
    router "$net-rb"
    in_ns net sysctl -qw net.ipv4.ip_forward=1
    in_ns net nft 'table inet ag5count {
        counter direct { }
        chain forward { type filter hook forward priority -10; meta l4proto udp counter name direct; }
    }'

    # Keys and configs, as a person would make them.
    local device
    "$relay" new-certificate "$dir/relay-tls" >"$dir/relay-tls.entry" 2>/dev/null
    for device in laptop server guest; do
        "$agent" keygen "$dir/$device" >"$dir/$device.public" 2>/dev/null
    done
    write_config laptop 1 2
    write_config server 2 3
    write_config guest 3 4
    peer server 2 3 | tee -a "$dir/guest/agent.toml" >>"$dir/laptop/agent.toml"
    { peer laptop 1 2; peer guest 3 4; } >>"$dir/server/agent.toml"
}
write_config() { # write_config NAME ID LAST_NUMBER_OF_ADDRESS
    cat >"$dir/$1/agent.toml" <<EOF
[device]
name = "$1"
id = $2
address = "10.77.0.$3"
network = "10.77.0.0/24"
tunnel_key_file = "tunnel.key"
path_key_file = "path.key"

[connection]
listen = "0.0.0.0:41000"
stun_server = "203.0.113.1:3478"
relay = { address = "203.0.113.1:8080", name = "lab-relay", $(cat "$dir/relay-tls.entry") }
EOF
}
peer() {
    printf '\n[[peers]]\nname = "%s"\nid = %s\naddress = "10.77.0.%s"\n' "$1" "$2" "$3"
    cat "$dir/$1.public"
}
rule() { # rule WHOSE_CONFIG SOURCE SERVICE: SOURCE may use SERVICE on server
    printf '\n[[rules]]\nsource = "%s"\ndestination = "server"\nservice = "%s"\n' "$2" "$3" >>"$dir/$1/agent.toml"
}
both_allow() { rule laptop laptop "$1"; rule server laptop "$1"; }

start_relay() { # start_relay [--no-tls]
    local id_laptop id_server id_guest
    id_laptop=$(awk -F'"' '/path_id/ {print $2}' "$dir/laptop.public")
    id_server=$(awk -F'"' '/path_id/ {print $2}' "$dir/server.public")
    id_guest=$(awk -F'"' '/path_id/ {print $2}' "$dir/guest.public")
    # STUN gets one exact address, or it may answer from the wrong card.
    local protection=(--tls "$dir/relay-tls")
    [ $# = 0 ] || protection=("$1")
    in_ns net "$relay" "${protection[@]}" --stun 203.0.113.1:3478 --name lab-relay \
        --allow "$id_laptop:$id_server" --allow "$id_guest:$id_server" >"$dir/relay.log" 2>&1 &
    wait_for 5 '^relay = ' "$dir/relay.log"
}
start_agents() {
    local device
    for device in "$@"; do
        "$agent" check "$dir/$device/agent.toml" >"$dir/check.log" 2>&1 || fail "the config of $device"
        # Namespaces share one file system, so each agent needs a place of its own to answer.
        in_ns "$device" "$agent" run "$dir/$device/agent.toml" --socket "$dir/$device/agent.sock" >"$dir/$device.log" 2>&1 &
    done
    for device in "$@"; do wait_for 5 'ready:' "$dir/$device.log"; done
}
wait_for_direct() {
    wait_for 40 'path is direct' "$dir/laptop.log"
    wait_for 40 'laptop: path is direct' "$dir/server.log"
}
serve() { # serve PORT FILE [BYTES_PER_SECOND]
    in_ns server python3 "$here/transfer.py" serve 10.77.0.3 "$@" &
    until in_ns server ss -Hltn "sport = :$1" | grep -q .; do sleep 0.05; done
}
get() { # get WHO PORT RESULT_FILE [PROGRESS_FILE]
    in_ns "$1" python3 "$here/transfer.py" get 10.77.0.3 "$2" ${4:+"$4"} >"$3" 2>&1
}
same_file() { # same_file ORIGINAL RESULT_FILE
    [ "$(sha256sum <"$1" | cut -d' ' -f1)" = "$(field sha256 "$2")" ] || { cat "$2"; fail "the copy differs"; }
}
# Asks the agents to stop, as a service manager would, and checks that they cleaned up.
stop_agents() {
    local device
    for device in "$@"; do signal TERM meshnet-agent "$device"; done
    for device in "$@"; do
        wait_for 5 'stopped' "$dir/$device.log"
        ! in_ns "$device" ip link show meshnet0 >/dev/null 2>&1 || fail "$device still has its card"
        grep 'total ' "$dir/$device.log" | sed "s/^.*total/  $device total:/"
    done
}

# ------------------------------------------------------------------- the story

story() {
    make_internet story
    both_allow ping
    both_allow tcp/8000
    both_allow tcp/8001
    rule server guest ping
    rule guest guest ping
    rule guest guest tcp # the server never agreed to this one
    yes "$marker" | head -c 3000000 >"$dir/file" || true
    in_ns net tcpdump -Z root -U -n -s 0 -i any -w "$dir/outside.pcap" 'udp or tcp' 2>"$dir/outside.txt" &
    wait_for 5 'listening on' "$dir/outside.txt"

    direct is cut
    start_relay
    start_agents laptop server guest
    in_ns server tcpdump -Z root -U -n -i meshnet0 -w "$dir/inside.pcap" 2>"$dir/inside.txt" &
    wait_for 5 'listening on' "$dir/inside.txt"
    serve 8000 "$dir/file"
    serve 8001 "$dir/file" 200000
    wait_for 10 'session ready' "$dir/laptop.log"
    wait_for 10 'session ready' "$dir/guest.log"

    echo '--- 1. Direct UDP is blocked, so everything goes over the relay'
    in_ns laptop ping -c 3 -i 0.3 -W 2 -p "$(printf %s "$marker" | od -An -tx1 | tr -d ' \n')" 10.77.0.3
    # The guest tries its luck meanwhile.
    { in_ns guest ping -c 2 -i 0.3 -W 2 10.77.0.3 >"$dir/guest-ping" || true
      get guest 8000 "$dir/guest-get" || true; } &
    local guest_job=$!
    local relay_0 relay_1 relay_2 direct_0 direct_1
    relay_0=$(relay_bytes)
    get laptop 8000 "$dir/get-1" || { cat "$dir/get-1"; fail 'download over the relay'; }
    same_file "$dir/file" "$dir/get-1"
    relay_1=$(relay_bytes)
    echo "3000000 bytes downloaded and intact. The relay counted $((relay_1 - relay_0)) more bytes."
    at_least $((relay_1 - relay_0)) 3000000 'bytes over the relay'

    echo '--- 2. Direct UDP works again; the same download'
    direct works
    wait_for_direct
    relay_1=$(relay_bytes) direct_0=$(direct_bytes)
    get laptop 8000 "$dir/get-2" || { cat "$dir/get-2"; fail 'download over direct'; }
    direct_1=$(direct_bytes)
    same_file "$dir/file" "$dir/get-2"
    relay_2=$(relay_bytes)
    echo "3000000 bytes downloaded and intact. The relay counted $((relay_2 - relay_1)) more bytes,"
    echo "a counter between the two routers counted $((direct_1 - direct_0)) bytes of direct UDP."
    at_most $((relay_2 - relay_1)) 50000 'bytes over the relay'
    at_least $((direct_1 - direct_0)) 3000000 'bytes of direct UDP'

    echo '--- 3. The guest gave itself permission. The server did not'
    wait "$guest_job"
    grep 'packets transmitted' "$dir/guest-ping" | sed 's/^/guest, ping (allowed):        /'
    echo "guest, tcp/8000 (not allowed): $(cat "$dir/guest-get")"
    grep -q ' 0% packet loss' "$dir/guest-ping" || fail 'the guest should be able to ping'
    grep -q -i 'timed\? \?out' "$dir/guest-get" || fail 'the guest should get no answer at all'
    wait_for 12 ' in: .* [1-9][0-9]* refused by the rules' "$dir/server.log"
    grep ' in: ' "$dir/server.log" | tail -n 1 | sed 's/^/server says: /'

    echo '--- 4. Access is taken away in the middle of a download'
    { get laptop 8001 "$dir/get-3" "$dir/progress" || true; } &
    in_ns laptop ping -c 30 -i 0.2 -W 2 10.77.0.3 >"$dir/ping-4" &
    local ping_job=$! before stopped later
    sleep 2.5
    before=$(cat "$dir/progress")
    at_least "$before" 200000 'bytes before the edit'
    say 'the rule for tcp/8001 is deleted from the config of the server only'
    python3 - "$dir/server/agent.toml" <<'EOF'
import sys
path = sys.argv[1]
rule = '\n[[rules]]\nsource = "laptop"\ndestination = "server"\nservice = "tcp/8001"\n'
text = open(path).read()
assert text.count(rule) == 1
open(path, "w").write(text.replace(rule, ""))
EOF
    wait_for 3 'config reloaded: 1 rule removed' "$dir/server.log"
    say "server says: $(grep 'config reloaded' "$dir/server.log" | cut -d']' -f2 | xargs)"
    sleep 0.3
    stopped=$(cat "$dir/progress")
    sleep 2.5
    later=$(cat "$dir/progress")
    echo "the download had $before bytes before the edit, $stopped just after it, $later 2.5 s later"
    [ "$stopped" = "$later" ] || fail 'the download continued'
    at_most "$later" 2900000 'bytes of the stopped download'
    wait "$ping_job" || fail 'ping stopped too'
    grep 'packets transmitted' "$dir/ping-4" | sed 's/^/ping, all the while: /'
    grep -q ' 0% packet loss' "$dir/ping-4" || fail 'ping was disturbed'

    echo '--- 5. Could anyone on the way read it?'
    signal INT tcpdump net
    signal INT tcpdump server
    wait_for 5 'dropped by kernel' "$dir/outside.txt"
    wait_for 5 'dropped by kernel' "$dir/inside.txt"
    grep -q '^0 packets dropped by kernel' "$dir/outside.txt" || fail 'the capture is incomplete'
    local outside inside
    outside=$(grep -aoF "$marker" "$dir/outside.pcap" | wc -l || true)
    inside=$(grep -aoF "$marker" "$dir/inside.pcap" | wc -l || true)
    echo "captured in the middle of the internet: $(awk '/packets captured/ {print $1}' "$dir/outside.txt") packets, $(stat -c %s "$dir/outside.pcap") bytes"
    echo "'$marker' found there: $outside times. On the server's virtual card: $inside times."
    at_most "$outside" 0 'readable secrets outside'
    at_least "$inside" 100000 'readable secrets inside'

    echo '--- 6. Everybody is asked to stop'
    stop_agents laptop server guest
    grep -q 'total out: .* 0 refused by the rules; in' "$dir/guest.log" || fail 'the guest refused itself'
    echo 'The whole log of the laptop:'
    cat "$dir/laptop.log"
}

cut_direct() {
    make_internet cut
    both_allow tcp/8000
    start_relay
    start_agents laptop server
    head -c 40000000 /dev/urandom >"$dir/file"
    serve 8000 "$dir/file" 2000000
    wait_for_direct
    local relay_0 relay_1
    relay_0=$(relay_bytes)
    say 'one download of 40 MB starts on the direct path, at 2 MB per second'
    get laptop 8000 "$dir/get" &
    local job=$!
    sleep 3
    say 'direct UDP is cut'
    direct is cut
    sleep 8
    say 'direct UDP works again'
    direct works
    wait "$job" || { cat "$dir/get"; fail 'the download broke'; }
    say "the same TCP connection finished in $(field seconds "$dir/get") s"
    same_file "$dir/file" "$dir/get"
    relay_1=$(relay_bytes)
    echo "all $(field bytes "$dir/get") bytes intact; longest pause: $(field longest_pause "$dir/get") s"
    echo "the relay carried $((relay_1 - relay_0)) bytes meanwhile"
    at_least $((relay_1 - relay_0)) 5000000 'bytes over the relay'
    stop_agents laptop server
    echo 'What the laptop said about the path:'
    grep 'path is' "$dir/laptop.log"
}

loss() {
    make_internet loss
    both_allow tcp/8000
    start_relay
    start_agents laptop server
    head -c 20000000 /dev/urandom >"$dir/file"
    serve 8000 "$dir/file"
    wait_for_direct
    local direct_0 direct_1 counted all lost
    direct loses 5
    direct_0=$(in_ns net nft list counter inet ag5count direct | awk '/packets/ {print $2}')
    get laptop 8000 "$dir/get" || { cat "$dir/get"; fail 'the download broke'; }
    direct_1=$(in_ns net nft list counter inet ag5count direct | awk '/packets/ {print $2}')
    counted=$(in_ns net nft list table inet ag5cut)
    lost=$(grep -o 'packets [0-9]*' <<<"$counted" | cut -d' ' -f2) all=$((direct_1 - direct_0))
    same_file "$dir/file" "$dir/get"
    echo "all $(field bytes "$dir/get") bytes intact after $(field seconds "$dir/get") s; longest pause: $(field longest_pause "$dir/get") s"
    awk -v lost="$lost" -v all="$all" 'BEGIN {printf "the internet dropped %d of %d packets: %.1f%%\n", lost, all, 100 * lost / all}'
    at_least "$lost" $((all * 3 / 100)) 'packets lost'
    stop_agents laptop server
}

# Another program takes away what leads packets into the virtual card. Then they go out into
# the local network instead, unencrypted, but only until the agent looks again.
card_changed() {
    make_internet changed
    both_allow ping
    start_relay
    start_agents laptop server
    wait_for 10 'session ready' "$dir/laptop.log"
    in_ns ra tcpdump -Z root -l -n -i ag5lan icmp >"$dir/clear" 2>"$dir/clear.txt" &
    wait_for 5 'listening on' "$dir/clear.txt"
    local what lines before meanwhile all=0
    in_ns laptop sysctl -qw net.ipv4.conf.meshnet0.promote_secondaries=1 # systemd wants it so
    for what in 'address flush dev meshnet0' 'address add 10.77.0.99/24 dev meshnet0' 'route del 10.77.0.0/24 dev meshnet0' 'link set meshnet0 down'; do
        echo "--- ip $what"
        lines=$(wc -l <"$dir/laptop.log") before=$(unencrypted)
        ip -n "$net-laptop" $what
        if [ "$what" != "${what#address add}" ]; then # the new one takes the place of ours
            echo '    ip address del 10.77.0.2/24 dev meshnet0'
            ip -n "$net-laptop" address del 10.77.0.2/24 dev meshnet0
        fi
        in_ns laptop ping -c 1 -W 0.2 10.77.0.3 >/dev/null 2>&1 || true
        news "$lines" '10.77.0.0/24: '
        if [ "$what" = 'link set meshnet0 down' ]; then
            sleep 6 # so there is one more look, which must not say the same again
            lines=$(wc -l <"$dir/laptop.log")
            ip -n "$net-laptop" link set meshnet0 up
            news "$lines" 'open again'
            [ "$(grep -c 'Network is down' "$dir/laptop.log")" = 1 ] || fail 'it said that more than once'
        fi
        meanwhile=$(unencrypted)
        all=$((all + meanwhile - before))
        in_ns laptop ping -c 3 -i 0.2 -W 2 10.77.0.3 >"$dir/ping" || true
        grep 'packets transmitted' "$dir/ping" | sed 's/^/ping: /'
        grep -q ' 0% packet loss' "$dir/ping" || fail 'the virtual network does not work'
        [ "$(unencrypted)" = "$meanwhile" ] || fail 'packets still leave unencrypted'
        in_ns laptop ip route show 10.77.0.0/24 | grep -q 'dev meshnet0 .*src 10.77.0.2' || fail 'not the route of before'
    done
    echo "until the agent looked again, $all pings for the server went to the router, unencrypted; afterwards 0"
    at_least "$all" 1 'packets, or this could not have seen any'
    stop_agents laptop server
}
news() { # news LINES TEXT: waits for this text in the laptop's log, after so many lines
    local end=$(($(uptime_ms) + 7000))
    until tail -n "+$(($1 + 1))" "$dir/laptop.log" | grep -- "$2"; do
        [ "$(uptime_ms)" -lt "$end" ] || fail "the agent does not say '$2'"
        sleep 0.05
    done
}
# Pings for the virtual network that came to the router as they are. A ping for the router
# itself comes first: what was sent before it has been counted.
unencrypted() {
    local seen
    seen=$(grep -c '> 10.1.0.1: ICMP echo request' "$dir/clear" || true)
    in_ns laptop ping -c 1 -W 2 10.1.0.1 >/dev/null
    until [ "$(grep -c '> 10.1.0.1: ICMP echo request' "$dir/clear")" -gt "$seen" ]; do sleep 0.02; done
    grep -c '> 10.77.0..*: ICMP echo request' "$dir/clear" || true
}

# Nobody else may be able to hold up an agent: not whoever reads its log, nor a name server.
held_up() {
    make_internet held
    both_allow ping
    start_relay
    start_agents server

    echo '--- 1. Nobody reads the log of the laptop, as after Ctrl-S in its terminal'
    mkfifo "$dir/pipe"
    exec 8<>"$dir/pipe" # so that it has a reader, who never reads
    dd if=/dev/zero of="$dir/pipe" oflag=nonblock bs=4096 2>/dev/null || true
    in_ns laptop "$agent" run "$dir/laptop/agent.toml" --socket "$dir/laptop/agent.sock" >"$dir/pipe" 2>&1 &
    local job=$! begun
    begun=$(uptime_ms)
    until in_ns laptop ping -c 1 -W 0.2 10.77.0.3 >/dev/null 2>&1; do
        at_most $(($(uptime_ms) - begun)) 10000 'ms without an answer to ping'
    done
    in_ns laptop ping -c 10 -i 0.2 -W 2 10.77.0.3 >"$dir/ping" || true
    grep 'packets transmitted' "$dir/ping" | sed 's/^/ping: /'
    grep -q ' 0% packet loss' "$dir/ping" || fail 'ping was disturbed'
    signal TERM meshnet-agent laptop
    ends_soon "$job"

    echo '--- 2. The relay has a name, and the only name server does not answer'
    sed -i 's/203.0.113.1:8080/relay.example:8080/' "$dir/guest/agent.toml"
    echo 'nameserver 192.0.2.99' >"$dir/resolv.conf"
    ip -n "$net-guest" neigh add 192.0.2.99 lladdr 02:00:00:00:00:99 dev ag5eth # nobody has this one
    guest() { # guest LOG. What `ip netns exec` mounts is seen by nobody else.
        in_ns guest sh -c 'mount --bind "$1" /etc/resolv.conf && exec "$2" run "$3"' - \
            "$dir/resolv.conf" "$agent" "$dir/guest/agent.toml" >"$1" 2>&1
    }
    guest "$dir/guest.log" &
    job=$!
    wait_for 5 'ready:' "$dir/guest.log"
    sleep 1 # so that it is certainly asking
    signal TERM meshnet-agent guest
    wait_for 5 'stopped' "$dir/guest.log"
    guest "$dir/guest-2.log" & # the next one gets the card at once
    wait_for 3 'ready:' "$dir/guest-2.log"
    ends_soon "$job"
    signal TERM meshnet-agent guest
    wait_for 5 'stopped' "$dir/guest-2.log"
    stop_agents server
}
ends_soon() { # ends_soon JOB: an agent that was asked to stop
    local begun
    begun=$(uptime_ms)
    while kill -0 "$1" 2>/dev/null; do
        at_most $(($(uptime_ms) - begun)) 4000 'ms, and it still runs'
        sleep 0.05
    done
    echo "asked to stop, it was gone within $(($(uptime_ms) - begun)) ms"
}

# -------------------------------------------------------------- the slow extras

# outage NAME: with "busy", ping and a download keep trying all the while.
outage() {
    make_internet "$1"
    both_allow ping
    both_allow tcp/8000
    start_relay
    start_agents laptop server
    head -c 20000000 /dev/urandom >"$dir/file"
    serve 8000 "$dir/file" 1000000
    wait_for_direct
    if [ "$1" = busy ]; then
        in_ns laptop ping -i 0.5 10.77.0.3 >/dev/null &
        get laptop 8000 "$dir/get" &
        local job=$!
        sleep 3
    fi
    say 'the internet stops carrying anything'
    in_ns net nft 'table inet ag5cut {
        chain forward { type filter hook forward priority filter; drop; }
        chain input { type filter hook input priority filter; drop; }
    }'
    sleep 120
    say 'the internet works again'
    direct works
    local back
    back=$(cut -d' ' -f1 /proc/uptime)
    until in_ns laptop ping -c 1 -W 0.2 10.77.0.3 >/dev/null; do
        awk -v b="$back" '$1 - b > 90 {exit 1}' /proc/uptime || fail 'no ping after 90 s'
    done
    say "first ping answered, $(awk -v b="$back" '{printf "%.1f", $1 - b}' /proc/uptime) s later"
    if [ "$1" = busy ]; then
        wait "$job" || { cat "$dir/get"; fail 'the download broke'; }
        same_file "$dir/file" "$dir/get"
        say "the download that was under way finished, intact; longest pause: $(field longest_pause "$dir/get") s"
    fi
    stop_agents laptop server
    echo 'The log of the laptop:'
    cat "$dir/laptop.log"
}

relay_cpu_ms() { # processor time used by the relay so far
    local pid
    for pid in $(ip netns pids "$net-net"); do
        [ "$(cat "/proc/$pid/comm")" != meshnet-relay ] || awk '{print ($14 + $15) * 10}' "/proc/$pid/stat"
    done
}
measure() { # measure NAME: both ways, and how busy that kept the relay
    local cpu clock
    cpu=$(relay_cpu_ms) clock=$(uptime_ms)
    in_ns laptop iperf3 -c 10.77.0.3 -t 5 -O 1 >"$dir/up"
    in_ns laptop iperf3 -c 10.77.0.3 -t 5 -O 1 -R >"$dir/down"
    cpu=$((($(relay_cpu_ms) - cpu) * 100 / ($(uptime_ms) - clock)))
    awk -v name="$1" -v cpu="$cpu" '/receiver/ {rate[FILENAME ~ /up$/] = $7 " " $8}
        END {printf "%-18s laptop to server %s, server to laptop %s, relay busy %d%% of one core\n", name, rate[1], rate[0], cpu}' "$dir/up" "$dir/down"
}
speed() {
    make_internet speed
    both_allow tcp/5201
    direct is cut
    in_ns server iperf3 -s >/dev/null &
    # By turns, so that whatever else this computer is doing hits both alike.
    local way entry
    for way in with without with without; do
        if [ "$way" = with ]; then
            entry=$(cat "$dir/relay-tls.entry")
            start_relay
        else
            entry='tls = "none"'
            start_relay --no-tls
        fi
        sed -i "s/tls = .* }$/$entry }/" "$dir/laptop/agent.toml" "$dir/server/agent.toml"
        start_agents laptop server
        wait_for 10 'session ready' "$dir/laptop.log"
        wait_for 10 'path is relay' "$dir/laptop.log"
        measure "relay, $way TLS"
        stop_agents laptop server >/dev/null
        signal TERM meshnet-relay net
        until [ -z "$(relay_cpu_ms)" ]; do sleep 0.05; done
    done
    start_relay
    sed -i "s/tls = .* }$/$(cat "$dir/relay-tls.entry") }/" "$dir/laptop/agent.toml" "$dir/server/agent.toml"
    direct works
    start_agents laptop server
    wait_for_direct
    measure direct
    stop_agents laptop server
}

# ------------------------------------------------------------------------ main

case "$mode" in
    story) jobs_to_run=(story cut_direct loss card_changed held_up) profile=debug ;;
    outage) jobs_to_run=('outage busy' 'outage idle') profile=debug ;;
    speed) jobs_to_run=(speed) profile=release ;;
    *) echo "usage: demo.sh [outage|speed]"; exit 2 ;;
esac
echo "building ($profile)..."
build=(cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-agent -p meshnet-relay)
[ "$profile" = debug ] || build+=(--release)
[ -n "${MESHNET_BUILT:-}" ] || "${build[@]}"
agent=$CARGO_TARGET_DIR/$profile/meshnet-agent relay=$CARGO_TARGET_DIR/$profile/meshnet-relay

declare -A titles=(
    [story]='Relay, direct, a greedy guest, and taking access away'
    [cut_direct]='Direct path cut for 8 seconds during a download'
    [loss]='5% packet loss during a download'
    [card_changed]='Another program changes the virtual card'
    [held_up]='Nobody reads the log, and no name server answers'
    ['outage busy']='Nothing works for two minutes, while programs keep trying'
    ['outage idle']='Nothing works for two minutes, and nobody tries'
    [speed]='Throughput'
)
started=$(cut -d' ' -f1 /proc/uptime)
echo "running: ${jobs_to_run[*]} ..."
declare -A job
for name in "${jobs_to_run[@]}"; do
    # The words of a name are a function and its argument.
    # They must not inherit the lock.
    $name >"$work/${name// /-}.txt" 2>&1 9>&- &
    job[$name]=$!
done
failed=0
for name in "${jobs_to_run[@]}"; do
    result=PASS
    wait "${job[$name]}" || result=FAIL failed=1
    printf '\n=== %s\n' "${titles[$name]}"
    cat "$work/${name// /-}.txt"
    echo "RESULT: $result"
done
say 'done'
exit "$failed"
