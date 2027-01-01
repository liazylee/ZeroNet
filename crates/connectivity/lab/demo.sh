#!/usr/bin/env bash
# Two devices behind two simulated routers, plus a public server with STUN and
# a relay. Seven situations run at the same time, each in its own set of
# network namespaces. Most look like this:
#
#   device a --- router a --- internet (STUN + relay) --- router b --- device b
#   10.1.0.2     203.0.113.2     .1            .1     198.51.100.2     10.2.0.2
#
# In one, device b is on router a's network too, as 10.1.0.3. In another, device a
# pulls out its cable and goes on behind a third router, as 10.3.0.2 behind 192.0.2.2.
# Nobody tells a device where the other one is.
#
# MESHNET_PEER=<program> runs another build of the example "peer" in the same situations.
#
# Run as root in the lab (tests/network-lab/run.sh connectivity). Everything it creates starts
# with "cn2" and is removed at the end, also after Ctrl-C.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../../.." && pwd)
[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh connectivity"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh connectivity instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"

exec 9>/run/cn2-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespaces() {
    local ns
    for ns in $(ip netns list | awk '/^cn2-/ {print $1}'); do
        ip netns pids "$ns" | xargs -r kill 2>/dev/null || true
        ip netns delete "$ns" || true
    done
}
clean_up() {
    trap - EXIT INT TERM
    [ -z "$(jobs -p)" ] || kill $(jobs -p) 2>/dev/null || true
    remove_namespaces
    rm -rf "$work"
}
work=$(mktemp -d /tmp/cn2-demo.XXXXXX)
trap clean_up EXIT
trap 'exit 130' INT TERM
remove_namespaces

echo "building..."
[ -n "${MESHNET_BUILT:-}" ] || cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-relay
[ -n "${MESHNET_BUILT:-}" ] || cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-connectivity --example peer
relay_bin=$CARGO_TARGET_DIR/debug/meshnet-relay
peer_bin=${MESHNET_PEER:-$CARGO_TARGET_DIR/debug/examples/peer}
# Uptime, not the time of day: WSL may adjust the latter while we run.
uptime() { cut -d" " -f1 /proc/uptime; }
started=$(uptime)

say() { awk -v now="$(uptime)" -v start="$started" -v text="$1" 'BEGIN {printf "[%6.2fs] %s\n", now - start, text}'; }

# connect NS_1 DEV_1 ADDRESS_1 NS_2 DEV_2 ADDRESS_2: a cable between two namespaces.
connect() {
    ip -n "$1" link add "$2" type veth peer name "$5" netns "$4"
    ip -n "$1" address add "$3/24" dev "$2"
    ip -n "$4" address add "$6/24" dev "$5"
    ip -n "$1" link set "$2" up
    ip -n "$4" link set "$5" up
}

# plug NS ADDRESS ROUTER_NS PORT: a cable from a device to a router's switch.
plug() {
    ip -n "$1" link add cn2eth type veth peer name "$4" netns "$3"
    ip -n "$1" address add "$2/24" dev cn2eth
    ip -n "$1" link set cn2eth up
    ip -n "$3" link set "$4" master cn2lan up
}

# ipv6 NS DEV ADDRESS [GATEWAY]
ipv6() {
    ip -n "$1" address add "$3/64" dev "$2" nodad
    [ $# = 3 ] || ip -n "$1" -6 route add default via "$4"
}

# router NS NAT_OPTION: a home router. "random" gives every destination a
# different outside port, which is what makes a NAT "symmetric". IPv6 is not translated,
# but uninvited packets are dropped all the same.
router() {
    ip netns exec "$1" sysctl -qw net.ipv4.ip_forward=1
    ip netns exec "$1" nft -f - <<EOF
table inet cn2 {
    chain input {
        # Uninvited packets are dropped, like on a real router.
        type filter hook input priority filter; policy drop;
        ct state established,related accept
        iifname "cn2lan" accept
        meta l4proto ipv6-icmp accept # how IPv6 finds its neighbours
    }
    chain forward {
        type filter hook forward priority filter; policy drop;
        ct state established,related accept
        iifname "cn2lan" oifname "cn2wan" accept
        ct status dnat accept
    }
    chain postrouting {
        type nat hook postrouting priority srcnat;
        meta nfproto ipv4 oifname "cn2wan" masquerade $2
    }
}
EOF
}

# A cable from router NS to the internet: uplink NS NET_NS PORT THIS_END OTHER_END
uplink() {
    connect "$1" cn2wan "$4" "$2" "$3" "$5"
    ip -n "$1" route add default via "$5"
}

# scenario NAME SECONDS NAT_A NAT_B: builds one network and runs both devices.
# With NAT_B "same-lan", b is plugged into router a's network.
scenario() {
    local dir=$work/$1 n=cn2-$1 seconds=$2 ns bind_a=10.1.0.2:4000 bind_b=10.2.0.2:4000
    mkdir -p "$dir"
    for ns in a ra net rb b rc; do
        ip netns add "$n-$ns"
        ip netns exec "$n-$ns" sysctl -qw net.ipv4.ip_forward=0 # or it does what this computer does
        ip -n "$n-$ns" link set lo up
    done
    if [ "$4" = same-lan ]; then
        # The router's built-in switch, with a cable to each device.
        ip -n "$n-ra" link add cn2lan type bridge
        # A real switch does not ask the router's firewall. Linux does, if this
        # is on. The setting is this namespace's own.
        ip netns exec "$n-ra" sysctl -qe -w net.bridge.bridge-nf-call-iptables=0
        ip -n "$n-ra" address add 10.1.0.1/24 dev cn2lan
        ip -n "$n-ra" link set cn2lan up
        plug "$n-a" 10.1.0.2 "$n-ra" cn2port1
        plug "$n-b" 10.1.0.3 "$n-ra" cn2port2
        ip -n "$n-b" route add default via 10.1.0.1
        # Not told which address is theirs, so they must find out.
        bind_a=0.0.0.0:4000 bind_b=0.0.0.0:4000
    else
        connect "$n-a" cn2eth 10.1.0.2 "$n-ra" cn2lan 10.1.0.1
        connect "$n-b" cn2eth 10.2.0.2 "$n-rb" cn2lan 10.2.0.1
        ip -n "$n-b" route add default via 10.2.0.1
        router "$n-rb" "$4"
    fi
    uplink "$n-ra" "$n-net" cn2a 203.0.113.2 203.0.113.1
    uplink "$n-rb" "$n-net" cn2b 198.51.100.2 198.51.100.1
    ip -n "$n-a" route add default via 10.1.0.1
    router "$n-ra" "$3"
    ip netns exec "$n-net" sysctl -qw net.ipv4.ip_forward=1
    local more_b=()
    case $1 in
        ipv6)
            bind_a=0.0.0.0:4000 bind_b=0.0.0.0:4000
            for ns in ra rb net; do ip netns exec "$n-$ns" sysctl -qw net.ipv6.conf.all.forwarding=1; done
            ipv6 "$n-net" cn2a 2001:db8:1::1
            ipv6 "$n-net" cn2b 2001:db8:2::1
            ipv6 "$n-ra" cn2wan 2001:db8:1::2 2001:db8:1::1
            ipv6 "$n-rb" cn2wan 2001:db8:2::2 2001:db8:2::1
            ipv6 "$n-ra" cn2lan 2001:db8:a::1
            ipv6 "$n-rb" cn2lan 2001:db8:b::1
            ipv6 "$n-a" cn2eth 2001:db8:a::2 2001:db8:a::1
            ipv6 "$n-b" cn2eth 2001:db8:b::2 2001:db8:b::1
            ip -n "$n-net" -6 route add 2001:db8:a::/64 via 2001:db8:1::2
            ip -n "$n-net" -6 route add 2001:db8:b::/64 via 2001:db8:2::2
            ;;
        forwarded)
            # Somebody has told router b to pass on its port 5000, which works for strangers too.
            ip netns exec "$n-rb" nft -f - <<<'table inet cn2 { chain prerouting {
                type nat hook prerouting priority dstnat;
                meta nfproto ipv4 iifname "cn2wan" udp dport 5000 dnat ip to 10.2.0.2:4000; }; }'
            more_b=(--forwarded 198.51.100.2:5000)
            ;;
        moves)
            bind_a=0.0.0.0:4000
            connect "$n-a" cn2two 10.3.0.2 "$n-rc" cn2lan 10.3.0.1
            ip -n "$n-a" link set cn2two down
            uplink "$n-rc" "$n-net" cn2c 192.0.2.2 192.0.2.1
            router "$n-rc" ""
            ;;
    esac

    local id_a id_b
    id_a=$("$peer_bin" keygen "$dir/a.secret")
    id_b=$("$peer_bin" keygen "$dir/b.secret")
    od -An -tx1 -N32 /dev/urandom | tr -d ' \n' >"$dir/pair.secret"

    # STUN gets a fixed address: on 0.0.0.0 a machine with two network cards may
    # answer from the other card, and router b would drop that as uninvited.
    ip netns exec "$n-net" "$relay_bin" --tls "$dir/relay-tls" --stun 203.0.113.1:3478 --name lab-relay --allow "$id_a:$id_b" >"$dir/relay.log" 2>&1 9>&- &
    local relay_pid=$!
    until grep -q '^relay = ' "$dir/relay.log"; do
        kill -0 "$relay_pid" || { cat "$dir/relay.log"; return 1; }
        sleep 0.05
    done

    # Both devices reach the server at one address: it is one machine.
    local common=(--relay 203.0.113.1:8080 --relay-name lab-relay --stun 203.0.113.1:3478
        --relay-tls "$(grep -o 'sha256:[0-9a-f]*' "$dir/relay.log")"
        --pair-key "$dir/pair.secret" --started "$started" --seconds "$seconds")
    ip netns exec "$n-a" "$peer_bin" run --name a --key "$dir/a.secret" --peer "$id_b" --bind "$bind_a" "${common[@]}" 9>&- &
    local a_pid=$!
    ip netns exec "$n-b" "$peer_bin" run --name b --key "$dir/b.secret" --peer "$id_a" --bind "$bind_b" "${more_b[@]}" "${common[@]}" 9>&- &
    local b_pid=$!
    if [ "$1" = cut ]; then
        sleep 7
        say "--- the internet starts dropping direct UDP between the routers"
        ip netns exec "$n-net" nft -f - <<<'table inet cn2 { chain forward { type filter hook forward priority filter; meta l4proto udp drop; }; }'
        sleep 8
        say "--- direct UDP works again"
        ip netns exec "$n-net" nft delete table inet cn2
    fi
    if [ "$1" = moves ]; then
        sleep 7
        say "--- device a pulls out its cable, and plugs it into another router"
        ip -n "$n-a" link set cn2eth down
        ip -n "$n-a" link set cn2two up
        ip -n "$n-a" route add default via 10.3.0.1
    fi
    wait "$a_pid"
    wait "$b_pid"
    sleep 2.2 # the relay reports every two seconds
    # The last line about each direction. It holds the totals.
    awk '/ -> / {if (!($1 $3 in last)) way[++ways] = $1 $3; last[$1 $3] = $0}
        END {for (i = 1; i <= ways; i++) print "relay carried:" last[way[i]]}' "$dir/relay.log"
    kill "$relay_pid"
}

echo "running seven situations at once, about 30 seconds..."
declare -A job
scenario friendly  8  ""     ""     >"$work/friendly.txt"  2>&1 & job[friendly]=$!
scenario symmetric 12 random ""     >"$work/symmetric.txt" 2>&1 & job[symmetric]=$!
scenario cut       26 ""     ""     >"$work/cut.txt"       2>&1 & job[cut]=$!
scenario samelan   8  ""     same-lan >"$work/samelan.txt" 2>&1 & job[samelan]=$!
scenario ipv6      8  random random >"$work/ipv6.txt"      2>&1 & job[ipv6]=$!
scenario forwarded 8  random ""     >"$work/forwarded.txt" 2>&1 & job[forwarded]=$!
scenario moves     26 ""     ""     >"$work/moves.txt"     2>&1 & job[moves]=$!

failed=0
show() { # NAME TITLE FINAL_ROUTE
    wait "${job[$1]}" || failed=1
    printf '\n=== %s\n' "$2"
    grep "^\[" "$work/$1.txt" | sort -s -k1.2,1.8n || true
    grep -v "^\[" "$work/$1.txt" || true
    if [ "$(grep -c "finished on $3" "$work/$1.txt")" = 2 ]; then
        echo "RESULT: both devices finished on $3, as expected"
    else
        echo "RESULT: UNEXPECTED, wanted both devices to finish on $3"
        failed=1
    fi
}
show friendly  "(a) two friendly routers"                      direct
show symmetric "(b) router a is symmetric"                     relay
show cut       "(c) friendly routers, direct path cut for 8 s" direct
show samelan   "(d) both devices behind the same router"       direct
show ipv6      "(e) both routers are symmetric, but there is IPv6" direct
show forwarded "(f) router a is symmetric, router b passes on a port" direct
show moves     "(g) device a moves to another network"         direct
exit "$failed"
