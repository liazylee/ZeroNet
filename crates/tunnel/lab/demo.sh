#!/usr/bin/env bash
# Two simulated computers talk through the tunnel while tcpdump listens in two places:
# on the wire between them, and on the virtual card inside the tunnel.
# With the argument `kernel`, computer B runs the WireGuard built into Linux instead of ours.
# Run as root in the lab (tests/network-lab/run.sh tunnel). Everything created is named tun1*
# and removed on exit.
set -euo pipefail

[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh tunnel"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh tunnel instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"
crate="$(cd "$(dirname "$0")/.." && pwd)"
b_runs="${1:-ours}"
marker='MESHNET-SECRET!!'

exec 9>/run/tun1-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

[ -n "${MESHNET_BUILT:-}" ] || cargo build --quiet --manifest-path "$crate/Cargo.toml" --example tunnel_demo
demo="$CARGO_TARGET_DIR/debug/examples/tunnel_demo"

umask 077
work="$(mktemp -d /tmp/tun1.XXXXXX)"
remove_namespaces() {
    local ns
    for ns in $(ip netns list | awk '$1 ~ /^tun1-[ab]$/ {print $1}'); do
        ip netns pids "$ns" | xargs -r kill
        ip netns del "$ns"
    done
}
cleanup() {
    status=$?
    trap - EXIT
    set +e
    if [ "$status" -ne 0 ]; then tail -n 20 "$work"/*.log; fi
    remove_namespaces
    wait 2>/dev/null
    rm -rf "$work"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
remove_namespaces # which a killed run left behind

in_a() { ip netns exec tun1-a "$@"; }
in_b() { ip netns exec tun1-b "$@"; }
wait_for() { # wait_for <text> <file>
    for _ in $(seq 100); do
        if grep -q "$1" "$2" 2>/dev/null; then return; fi
        sleep 0.1
    done
    echo "timed out waiting for '$1' in $2" >&2
    return 1
}

echo '== 1. Two computers joined by one cable'
ip netns add tun1-a
ip netns add tun1-b
ip -n tun1-a link add tun1-wire type veth peer name tun1-wire netns tun1-b
ip -n tun1-a addr add 192.0.2.1/24 dev tun1-wire
ip -n tun1-b addr add 192.0.2.2/24 dev tun1-wire
ip -n tun1-a link set tun1-wire up
ip -n tun1-b link set tun1-wire up

echo '== 2. Each makes a key pair and starts its end of the tunnel'
key_a="$("$demo" genkey "$work/a.key")"
key_b="$("$demo" genkey "$work/b.key")"
echo "A is $key_a"
echo "B is $key_b"
in_a "$demo" run tun1-tun 10.77.0.1 "$work/a.key" 192.0.2.1:51820 "$key_b" 10.77.0.2 192.0.2.2:51820 >"$work/a.log" 2>&1 9>&- &
if [ "$b_runs" = kernel ]; then
    echo "B uses the WireGuard in Linux $(uname -r)"
    ip -n tun1-b link add tun1-tun type wireguard
    in_b python3 "$crate/lab/kernel_wireguard.py" tun1-tun "$work/b.key" 51820 "$key_a" 10.77.0.1
    ip -n tun1-b addr add 10.77.0.2/24 dev tun1-tun
    ip -n tun1-b link set tun1-tun mtu 1280 up
    echo ready >"$work/b.log"
else
    in_b "$demo" run tun1-tun 10.77.0.2 "$work/b.key" 192.0.2.2:51820 "$key_a" 10.77.0.1 192.0.2.1:51820 >"$work/b.log" 2>&1 9>&- &
fi
wait_for ready "$work/a.log"
wait_for ready "$work/b.log"

echo '== 3. Start listening, then ping B through the tunnel'
in_a tcpdump -Z root -U -n -i tun1-wire -w "$work/outside.pcap" udp port 51820 2>"$work/outside.log" 9>&- &
in_b tcpdump -Z root -U -n -i tun1-tun -w "$work/inside.pcap" icmp 2>"$work/inside.log" 9>&- &
wait_for 'listening on' "$work/outside.log"
wait_for 'listening on' "$work/inside.log"
in_a ping -c 3 -i 0.3 -W 2 -p "$(printf %s "$marker" | od -An -tx1 | tr -d ' \n')" 10.77.0.2
echo '-- the largest packet the tunnel card accepts (1280 bytes), fragmentation forbidden'
in_a ping -c 1 -W 2 -M do -s 1252 10.77.0.2 | grep 'bytes from'
if [ "$b_runs" = kernel ]; then
    echo '-- 5 MB over TCP, from the kernel side to ours'
    head -c 5000000 /dev/urandom >"$work/file"
    in_b python3 -u -m http.server --directory "$work" --bind 10.77.0.2 8000 >"$work/http.log" 2>&1 9>&- &
    wait_for Serving "$work/http.log"
    in_a python3 -c 'import sys, urllib.request as u; sys.stdout.buffer.write(u.urlopen("http://10.77.0.2:8000/file", timeout=20).read())' >"$work/copy"
    cmp "$work/file" "$work/copy" && echo 'arrived intact'
fi
sleep 0.5

echo '== 4. What each listener saw'
echo "-- on the wire (the first 12 messages):"
tcpdump -n -c 12 -r "$work/outside.pcap" 2>/dev/null
echo '-- inside the tunnel:'
tcpdump -n -r "$work/inside.pcap" 2>/dev/null
outside="$(grep -aoF "$marker" "$work/outside.pcap" | wc -l || true)"
inside="$(grep -aoF "$marker" "$work/inside.pcap" | wc -l || true)"
echo "times '$marker' is readable on the wire:       $outside"
echo "times '$marker' is readable inside the tunnel: $inside"
[ -s "$work/outside.pcap" ] && [ "$outside" -eq 0 ] && [ "$inside" -gt 0 ]
echo 'PASS'
