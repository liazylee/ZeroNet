#!/usr/bin/env bash
# A laptop far away uses a camera that cannot run MeshNet, through a gateway beside it:
#
#   laptop --- router a --- internet (STUN + relay) --- site router --+-- gateway 192.168.10.10
#   10.1.0.2   203.0.113.2      .1  | |  .1     198.51.100.2     .1   +-- camera  192.168.10.50
#                              guest   tablet                         +-- printer 192.168.10.51
#                          192.0.2.2   198.18.0.2
#   The gateway has a second network, 172.30.0.0/24, which it does not publish.
#   Virtual network 10.77.0.0/24: laptop .2, tablet .3, guest .4, gateway .10
#
# usage: demo.sh          four situations, side by side (about half a minute)
#        demo.sh restarts hundreds of restarts and kills at bad moments (about a minute)
#
# Run as root in the lab (tests/network-lab/run.sh gateway). Everything it creates starts with
# "gw7" and is removed at the end, also after Ctrl-C. Cards called "meshnet0" and the rules of
# the gateway exist only inside those namespaces.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh gateway"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh gateway instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"

exec 9>/run/gw7-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespaces() {
    local ns try
    for ns in $(ip netns list | awk '/^gw7-/ {print $1}'); do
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
work=$(mktemp -d /tmp/gw7-demo.XXXXXX)
trap clean_up EXIT
trap 'exit 130' INT TERM
remove_namespaces

# ---------------------------------------------------------------- small helpers

# Uptime, not the time of day: WSL sometimes corrects the latter by seconds.
uptime_ms() { local up; read -r up _ </proc/uptime; echo "${up/./}0"; }
fail() { # Only called inside a situation, so there is something to look at.
    echo "FAILED: $*"
    tail -n 25 "$dir"/*.log
    exit 1
}
# within SECONDS COMMAND...: repeats it until it succeeds.
within() {
    local end=$(($(uptime_ms) + $1 * 1000))
    shift
    until "$@" >/dev/null 2>&1; do
        [ "$(uptime_ms)" -lt "$end" ] || fail "not in time: $*"
        sleep 0.05
    done
}
# hears SECONDS WHO TEXT [NUMBER]: until this text is in the log of WHO, NUMBER times.
hears() { within "$1" said "$2" "$3" "${4:-1}"; }
said() { [ "$(grep -c -- "$2" "$dir/$1.log")" -ge "$3" ]; }
quote() { sed 's/^/    /'; }

# --------------------------------------------------------- building an internet

# connect NS_1 DEVICE_1 ADDRESS_1 NS_2 DEVICE_2 ADDRESS_2: a cable.
connect() {
    ip -n "$1" link add "$2" type veth peer name "$5" netns "$4"
    ip -n "$1" address add "$3/24" dev "$2"
    ip -n "$4" address add "$6/24" dev "$5"
    ip -n "$1" link set "$2" up
    ip -n "$4" link set "$5" up
}
# plug MACHINE DEVICE ADDRESS: into the switch at the site. The switch has a namespace of
# its own, because some kernels apply the rules of a router to what its bridge carries.
plug() {
    ip -n "$net-$1" link add "$2" type veth peer name "gw7-$1" netns "$net-switch"
    ip -n "$net-switch" link set "gw7-$1" master gw7bridge up
    ip -n "$net-$1" address add "$3/24" dev "$2"
    ip -n "$net-$1" link set "$2" up
}
# A router: lets answers in, and drops everything uninvited.
router() {
    ip netns exec "$1" sysctl -qw net.ipv4.ip_forward=1
    ip netns exec "$1" nft -f - <<'RULES'
table inet gw7 {
    chain input {
        type filter hook input priority filter; policy drop;
        ct state established,related accept
        iifname "gw7lan" accept
    }
    chain forward {
        type filter hook forward priority filter; policy drop;
        ct state established,related accept
        iifname "gw7lan" oifname "gw7wan" accept
    }
    chain postrouting {
        type nat hook postrouting priority srcnat;
        oifname "gw7wan" masquerade
    }
}
RULES
}

# The functions below work on one internet: $net is its prefix, $dir its files.
in_ns() { local ns=$net-$1; shift; ip netns exec "$ns" "$@"; }
# signal SIGNAL PROGRAM NAMESPACE. Not pkill: namespaces do not hide other processes.
signal() {
    local pid
    for pid in $(ip netns pids "$net-$3"); do
        [ "$(cat "/proc/$pid/comm" 2>/dev/null)" != "$2" ] || kill "-$1" "$pid"
    done
}
make_internet() { # make_internet NAME
    net=gw7-$1 dir=$work/$1
    mkdir "$dir"
    local ns device
    for ns in laptop ra net tablet guest site switch gateway camera printer other; do
        ip netns add "$net-$ns"
        ip netns exec "$net-$ns" sysctl -qw net.ipv4.ip_forward=0 # or it does what this computer does
        ip -n "$net-$ns" link set lo up
    done
    ip -n "$net-switch" link add gw7bridge type bridge
    ip -n "$net-switch" link set gw7bridge up
    plug site gw7lan 192.168.10.1
    plug gateway gw7eth 192.168.10.10
    plug camera gw7eth 192.168.10.50 # and no default route: it only knows its own network
    plug printer gw7eth 192.168.10.51
    connect "$net-gateway" gw7two 172.30.0.1 "$net-other" gw7eth 172.30.0.2
    connect "$net-laptop" gw7eth 10.1.0.2 "$net-ra" gw7lan 10.1.0.1
    connect "$net-ra" gw7wan 203.0.113.2 "$net-net" gw7a 203.0.113.1
    connect "$net-site" gw7wan 198.51.100.2 "$net-net" gw7b 198.51.100.1
    connect "$net-guest" gw7eth 192.0.2.2 "$net-net" gw7c 192.0.2.1
    connect "$net-tablet" gw7eth 198.18.0.2 "$net-net" gw7d 198.18.0.1
    ip -n "$net-laptop" route add default via 10.1.0.1
    ip -n "$net-gateway" route add default via 192.168.10.1
    ip -n "$net-other" route add default via 172.30.0.1
    ip -n "$net-ra" route add default via 203.0.113.1
    ip -n "$net-site" route add default via 198.51.100.1
    ip -n "$net-guest" route add default via 192.0.2.1
    ip -n "$net-tablet" route add default via 198.18.0.1
    router "$net-ra"
    router "$net-site"
    in_ns net sysctl -qw net.ipv4.ip_forward=1

    # Keys and configs, as a person would make them. Only the gateway's own config says
    # what is really published and allowed. The others believe what they like.
    for device in laptop tablet guest gateway; do
        "$agent" keygen "$dir/$device" >"$dir/$device.public" 2>/dev/null
    done
    "$relay" new-certificate "$dir/relay-tls" >"$dir/relay.entry" 2>/dev/null
    write_config gateway 10 10 'publishes = ["192.168.10.0/24"]'
    { peer laptop 1 2; peer tablet 2 3; peer guest 3 4
      rule laptop 192.168.10.50 tcp/8000
      rule laptop 192.168.10.50 tcp/8001
      rule laptop 192.168.10.50 tcp/8002
      rule laptop 192.168.10.50 ping
      rule laptop gateway ping
      rule tablet 192.168.10.50 tcp/8000; } >>"$dir/gateway/agent.toml"
    write_config laptop 1 2
    write_config tablet 2 3
    write_config guest 3 4
    for device in laptop tablet guest; do
        { peer gateway 10 10 'publishes = ["192.168.10.0/24", "172.30.0.0/24"]'
          rule $device gateway ping
          rule $device 192.168.10.0/24 tcp
          rule $device 192.168.10.0/24 ping
          rule $device 172.30.0.0/24 tcp; } >>"$dir/$device/agent.toml"
    done
    serve camera 192.168.10.50 8000
    serve camera 192.168.10.50 22
    serve printer 192.168.10.51 8000
    serve other 172.30.0.2 8000
    start_relay
}
write_config() { # write_config NAME ID LAST_NUMBER_OF_ADDRESS [MORE]
    cat >"$dir/$1/agent.toml" <<CONFIG
[device]
name = "$1"
id = $2
address = "10.77.0.$3"
network = "10.77.0.0/24"
tunnel_key_file = "tunnel.key"
path_key_file = "path.key"
${4:-}

[connection]
listen = "0.0.0.0:41000"
stun_server = "203.0.113.1:3478"
relay = { address = "203.0.113.1:8080", name = "lab-relay", $(cat "$dir/relay.entry") }
CONFIG
}
peer() { # peer NAME ID LAST_NUMBER_OF_ADDRESS [MORE]
    printf '\n[[peers]]\nname = "%s"\nid = %s\naddress = "10.77.0.%s"\n%s\n' "$1" "$2" "$3" "${4:-}"
    cat "$dir/$1.public"
}
rule() { # rule SOURCE DESTINATION SERVICE
    printf '\n[[rules]]\nsource = "%s"\ndestination = "%s"\nservice = "%s"\n' "$1" "$2" "$3"
}
# edit WHO OLD NEW: in the config, exactly once.
edit() {
    python3 - "$dir/$1/agent.toml" "$2" "$3" <<'CODE'
import sys
path, old, new = sys.argv[1:]
text = open(path).read()
assert text.count(old) == 1, old
open(path, "w").write(text.replace(old, new))
CODE
}

start_relay() {
    local allow=() device id gateway
    gateway=$(awk -F'"' '/path_id/ {print $2}' "$dir/gateway.public")
    for device in laptop tablet guest; do
        id=$(awk -F'"' '/path_id/ {print $2}' "$dir/$device.public")
        allow+=(--allow "$id:$gateway")
    done
    # STUN gets one exact address, or it may answer from the wrong card.
    in_ns net "$relay" --tls "$dir/relay-tls" --stun 203.0.113.1:3478 --name lab-relay "${allow[@]}" >"$dir/relay.log" 2>&1 &
    hears 5 relay '^relay = '
}
start_agents() {
    local device
    for device in "$@"; do
        in_ns "$device" "$agent" run "$dir/$device/agent.toml" --socket "$dir/$device/agent.sock" >"$dir/$device.log" 2>&1 &
    done
    for device in "$@"; do hears 5 "$device" 'ready:'; done
}
# Asks the agents to stop, as a service manager would, and checks that they cleaned up.
stop_agents() {
    local device
    for device in "$@"; do signal TERM meshnet-agent "$device"; done
    for device in "$@"; do
        hears 5 "$device" 'stopped'
        ! in_ns "$device" ip link show meshnet0 >/dev/null 2>&1 || fail "$device still has its card"
    done
}
talk() { local who=$1; shift; in_ns "$who" python3 "$here/talk.py" "$@"; }
serve() { # serve WHO ADDRESS PORT
    talk "$1" serve "$1" "$2" "$3" &
    within 5 listening "$1" "$3"
}
listening() { in_ns "$1" ss -Hltn "sport = :$2" | grep -q .; }
udp_listening() { in_ns "$1" ss -Hlun "sport = :$2" | grep -q .; }
transfer() { local who=$1; shift; in_ns "$who" python3 "$repo/apps/agent/lab/transfer.py" "$@"; }
ask() { local who=$1; shift; talk "$who" ask "$@"; }
no_answer() { # no_answer WHO ADDRESS PORT
    local result
    result=$(ask "$1" "$2" "$3" 'let me in' 2>&1) && fail "$1 reached $2 port $3: $result"
    grep -q -i 'timed\? \?out' <<<"$result" || fail "$1 to $2 port $3: $result"
    echo "    $1 to $2 port $3: $result"
}
capture() { # capture WHO CARD
    in_ns "$1" tcpdump -Z root -l -n -i "$2" ip >"$dir/$1.packets" 2>"$dir/$1.tcpdump" &
    within 5 grep -q 'listening on' "$dir/$1.tcpdump"
}
# seen WHO TEXT: how many captured packets contain it. The capture is of this moment only
# after everything sent has been written, so first something is sent that must be in it.
seen() { grep -c -- "$2" "$dir/$1.packets" || true; }

# Everything on a computer that a gateway or a laptop could change: rules, forwarding, our
# notes about it, IPv4 routes. Without counters, and without the virtual card, which comes
# and goes.
state_of() {
    in_ns "$1" nft --stateless list ruleset
    in_ns "$1" sh -c 'grep "" /proc/sys/net/ipv4/ip_forward /proc/sys/net/ipv4/conf/*/forwarding /proc/sys/net/ipv4/conf/*/tag' | grep -v meshnet0
    in_ns "$1" ip -4 route show table all | grep -v meshnet0
}
as_before() { # as_before WHO
    state_of "$1" >"$dir/$1.now"
    diff "$dir/$1.before" "$dir/$1.now"
}
changes() { as_before "$1" | grep '^[<>]' | quote || true; }

# --------------------------------------------------------------- the main story

story() {
    make_internet story
    head -c 3000000 /dev/urandom >"$dir/file"
    transfer camera serve 192.168.10.50 8001 "$dir/file" 200000 &
    transfer camera serve 192.168.10.50 8002 "$dir/file" &
    talk laptop serve laptop 0.0.0.0 8000 &
    capture camera gw7eth
    capture printer gw7eth
    capture other gw7eth
    state_of gateway >"$dir/gateway.before"
    state_of laptop >"$dir/laptop.before"
    start_agents gateway laptop tablet guest
    capture laptop meshnet0
    local who result
    for who in laptop tablet guest; do hears 10 "$who" 'session ready'; done
    hears 40 laptop 'path is direct'

    echo '--- 1. The laptop asks the camera, which is in another network and knows only its own'
    echo 'all routes of the camera:'
    in_ns camera ip route | quote
    result=$(ask laptop 192.168.10.50 8000 hello) || fail 'the camera does not answer'
    echo "the laptop is told:  $result"
    grep -q 'to 192.168.10.10$' <<<"$result" || fail 'the camera should see the address of the gateway'
    in_ns laptop ping -c 2 -i 0.2 -W 2 192.168.10.50 | grep 'packets transmitted' | sed 's/^/ping to the camera:  /'
    transfer laptop get 192.168.10.50 8002 >"$dir/get-1" 2>&1 || { cat "$dir/get-1"; fail 'the download broke'; }
    grep -q "sha256=$(sha256sum <"$dir/file" | cut -d' ' -f1)" "$dir/get-1" || fail 'the copy differs'
    echo 'a file of 3000000 bytes from the camera arrived intact'
    echo 'and the encrypted packets, whose way must not lead into the tunnel, go like this:'
    grep 'path is direct' "$dir/laptop.log" | tail -n 1 | quote

    echo '--- 2. The laptop and a guest gave themselves permission for everything. The gateway did not'
    local jobs=() job
    no_answer laptop 192.168.10.50 22 & jobs+=($!)
    no_answer laptop 192.168.10.51 8000 & jobs+=($!)
    no_answer laptop 172.30.0.2 8000 & jobs+=($!)
    no_answer guest 192.168.10.50 8000 & jobs+=($!)
    for job in "${jobs[@]}"; do wait "$job" || exit 1; done
    # So that the captures are known to be up to date.
    in_ns gateway ping -c 1 -W 2 192.168.10.51 >/dev/null
    in_ns gateway ping -c 1 -W 2 172.30.0.2 >/dev/null
    ask laptop 192.168.10.50 8000 'last one' >/dev/null
    within 3 grep -q 'last one\|\.8000: Flags \[F' "$dir/camera.packets"
    within 3 grep -q 'ICMP echo reply' "$dir/printer.packets"
    within 3 grep -q 'ICMP echo reply' "$dir/other.packets"
    echo "packets seen by the camera for port 22: $(seen camera '50\.22:'), for port 8000: $(seen camera '50\.8000:')"
    echo "packets seen by the printer: $(seen printer 'TCP\|Flags'), by the machine in the second network: $(seen other 'Flags') (besides one ping from the gateway to each)"
    [ "$(seen camera '50\.22:')$(seen printer 'Flags')$(seen other 'Flags')" = 000 ] || fail 'a refused packet arrived'
    hears 12 gateway ' in: .* [1-9][0-9]* refused by the rules'
    echo 'the gateway counted:'
    grep ' in: ' "$dir/gateway.log" | tail -n 1 | quote

    echo '--- 3. The camera tries to start a conversation, and to use the gateway as a router'
    in_ns camera ip route add 10.77.0.0/24 via 192.168.10.10
    in_ns camera ip route add 172.30.0.0/24 via 192.168.10.10
    jobs=()
    no_answer camera 10.77.0.2 8000 & jobs+=($!)
    no_answer camera 172.30.0.2 8000 & jobs+=($!)
    for job in "${jobs[@]}"; do wait "$job" || exit 1; done
    echo 'and it pretends to be the laptop, towards a program on the gateway that hears:'
    talk gateway hear 10.77.0.10 9000 >"$dir/heard" 2>&1 &
    within 5 udp_listening gateway 9000
    in_ns camera ip address add 10.77.0.2/32 dev lo
    talk camera shout 10.77.0.2 10.77.0.10 9000 'I am the laptop'
    in_ns camera ip address del 10.77.0.2/32 dev lo
    talk camera shout 192.168.10.50 10.77.0.10 9000 'I am the camera'
    talk gateway shout 10.77.0.10 10.77.0.10 9000 'I am this computer'
    within 3 grep -q 'this computer' "$dir/heard"
    within 3 grep -q 'the camera' "$dir/heard"
    quote <"$dir/heard"
    ! grep -q 'the laptop' "$dir/heard" || fail 'the gateway believed the camera'
    in_ns camera ip route del 10.77.0.0/24
    in_ns camera ip route del 172.30.0.0/24
    echo 'only out by the same card it may pass something on, as a bridge does between its ports:'
    # Or the camera would soon be told the direct way.
    in_ns camera sysctl -qw net.ipv4.conf.all.accept_redirects=0 net.ipv4.conf.gw7eth.accept_redirects=0
    in_ns camera ip route add 192.168.10.51 via 192.168.10.10
    ask camera 192.168.10.51 8000 'by a detour' >"$dir/detour" || fail 'the detour is closed'
    quote <"$dir/detour"
    in_ns camera ip route del 192.168.10.51
    echo 'dropped by the rules of the gateway:'
    in_ns gateway nft list table ip meshnet | grep 'drop' | sed 's/^\s*/    /'
    [ "$(in_ns gateway nft list table ip meshnet | grep -c 'packets [1-9].* drop')" = 3 ] || fail 'three of these should have counted'
    ask laptop 192.168.10.50 8000 'after that' >/dev/null
    within 3 grep -q '50\.8000: Flags \[F' "$dir/laptop.packets"
    local begun
    begun=$(grep -c 'IP 192.168.10.50.* Flags \[S\],' "$dir/laptop.packets" || true)
    echo "connections begun by the camera that reached the laptop's card: $begun"
    [ "$begun" = 0 ] || fail 'the camera reached the laptop'

    echo '--- 4. Two devices, both from their own port 40000, 200 questions each at the same time'
    jobs=()
    ask laptop 192.168.10.50 8000 'question of the laptop' 200 40000 >"$dir/answer-1" 2>&1 & jobs+=($!)
    ask tablet 192.168.10.50 8000 'question of the tablet' 200 40000 >"$dir/answer-2" 2>&1 & jobs+=($!)
    for job in "${jobs[@]}"; do wait "$job" || { cat "$dir"/answer-*; fail 'a wrong or missing answer'; }; done
    cat "$dir"/answer-* | quote
    echo 'how the gateway told them apart (port towards the camera, last column):'
    in_ns gateway conntrack -L -p tcp --orig-port-src 40000 2>/dev/null |
        sed -E 's/.*src=(10[^ ]*) .*sport=(40000) .*dport=([0-9]+) .*/    \1 port \2 -> port \3/' | sort

    echo '--- 5. Access is taken away in the middle of a download'
    { transfer laptop get 192.168.10.50 8001 "$dir/progress" >"$dir/get" 2>&1 || true; } &
    in_ns laptop ping -c 24 -i 0.2 -W 2 192.168.10.50 >"$dir/ping" &
    local ping_job=$! before stopped later
    within 5 test -s "$dir/progress"
    sleep 1.5
    before=$(cat "$dir/progress")
    [ "$before" -ge 100000 ] || fail "only $before bytes before the edit"
    edit gateway "$(rule laptop 192.168.10.50 tcp/8001)" ''
    hears 3 gateway 'config reloaded: 1 rule removed'
    sleep 0.3
    stopped=$(cat "$dir/progress")
    sleep 1.5
    later=$(cat "$dir/progress")
    echo "bytes before the edit: $before, just after it: $stopped, 1.5 s later: $later"
    [ "$stopped" = "$later" ] || fail 'the download continued'
    echo 'the kernel of the gateway still knows the connection, but nothing gets as far as that:'
    in_ns gateway conntrack -L -p tcp --orig-port-dst 8001 2>/dev/null | cut -c1-110 | quote
    in_ns gateway conntrack -L -p tcp --orig-port-dst 8001 2>/dev/null | grep -q ESTABLISHED || fail 'it should still be there'
    wait "$ping_job" || fail 'ping stopped too'
    grep 'packets transmitted' "$dir/ping" | sed 's/^/ping, all the while: /'
    grep -q ' 0% packet loss' "$dir/ping" || fail 'ping was disturbed'

    echo '--- 6. Everybody is asked to stop'
    echo 'while running, the gateway has:'
    changes gateway
    stop_agents laptop tablet guest gateway
    as_before gateway || fail 'the gateway is not as it was before'
    as_before laptop || fail 'the laptop is not as it was before'
    echo 'afterwards: rules, forwarding and routes of gateway and laptop are exactly as before'
    echo 'the whole log of the gateway:'
    quote <"$dir/gateway.log"
}

# ------------------------------------------- the same addresses at home and at work

same_addresses() {
    make_internet same
    ip netns add "$net-home"
    in_ns home sysctl -qw net.ipv4.ip_forward=0
    ip -n "$net-home" link set lo up
    state_of gateway >"$dir/gateway.before"
    join_wifi
    serve home 192.168.10.50 8000
    start_agents gateway laptop
    hears 10 laptop 'session ready'

    echo '--- 1. At home, the laptop is in a 192.168.10.0/24 too'
    grep '192.168.10.0/24' "$dir/laptop.log" | quote
    ask laptop 192.168.10.50 8000 'who is there' | quote
    in_ns laptop ping -c 2 -i 0.2 -W 2 10.77.0.10 | grep 'packets transmitted' | sed 's/^/ping to the gateway itself: /'
    grep -q ' 0% packet loss' <(in_ns laptop ping -c 2 -i 0.2 -W 2 10.77.0.10) || fail 'everything else should work'

    echo '--- 2. It leaves that network'
    ip -n "$net-laptop" link del gw7wifi
    hears 10 laptop '192.168.10.0/24: the way there is through gateway'
    in_ns laptop ip route show 192.168.10.0/24 | quote
    ask laptop 192.168.10.50 8000 'who is there' | quote
    hears 40 laptop 'path is direct'
    echo 'somebody deletes the route:'
    ip -n "$net-laptop" route del 192.168.10.0/24 dev meshnet0
    hears 10 laptop 'It is back'
    grep 'It is back' "$dir/laptop.log" | quote
    ask laptop 192.168.10.50 8000 'who is there' | quote

    echo '--- 3. It comes back'
    local before
    before=$(grep -c 'not reachable' "$dir/laptop.log")
    join_wifi
    # At once, not only at the next look of the agent.
    ask laptop 192.168.10.50 8000 'who is there now' | tee "$dir/at-once" | quote
    grep -q 'says the home' "$dir/at-once" || fail 'its own network should go first'
    hears 10 laptop 'not reachable' $((before + 1))
    in_ns laptop ip route show 192.168.10.0/24 | quote
    [ "$(in_ns laptop ip route show 192.168.10.0/24 | wc -l)" = 1 ] || fail 'one route too many'

    echo '--- 4. The gateway stops publishing, by an edit of its config'
    unpublish
    hears 3 gateway 'config reloaded: what this device publishes changed'
    grep 'config reloaded' "$dir/gateway.log" | quote
    within 3 as_before gateway
    echo 'its rules, forwarding and routes are as before the start, while it goes on running'
    stop_agents laptop gateway
    echo 'the log of the laptop:'
    quote <"$dir/laptop.log"
}
# Takes the published network out of the gateway's config, with the rules that name it.
unpublish() {
    python3 - "$dir/gateway/agent.toml" <<'CODE'
import sys
text = open(sys.argv[1]).read().replace('publishes = ["192.168.10.0/24"]', "")
blocks = text.split("\n[[rules]]")
open(sys.argv[1], "w").write("\n[[rules]]".join(b for b in blocks if '"192.168' not in b))
CODE
}
join_wifi() {
    connect "$net-laptop" gw7wifi 192.168.10.2 "$net-home" gw7eth 192.168.10.50
}

# ---------------------------------------------------------- killed without a warning

killed() {
    make_internet killed
    state_of gateway >"$dir/gateway.before"
    start_agents gateway laptop
    within 15 ask laptop 192.168.10.50 8000 hello
    echo '--- 1. kill -9'
    signal KILL meshnet-agent gateway
    within 5 gone gateway
    echo 'left behind:'
    changes gateway
    in_ns camera ip route add 172.30.0.0/24 via 192.168.10.10
    echo 'although one card still forwards, the camera cannot use that:'
    no_answer camera 172.30.0.2 8000
    in_ns camera ip route del 172.30.0.0/24

    echo '--- 2. Started again, and then asked to stop'
    mv "$dir/gateway.log" "$dir/gateway-1.log"
    start_agents gateway
    grep 'killed' "$dir/gateway.log" | quote
    within 30 ask laptop 192.168.10.50 8000 hello
    ask laptop 192.168.10.50 8000 'hello again' | quote
    stop_agents gateway
    as_before gateway || fail 'not as before'
    echo 'rules, forwarding and routes are exactly as before the first start'

    echo '--- 3. Killed again, and then started as an ordinary device'
    mv "$dir/gateway.log" "$dir/gateway-2.log"
    start_agents gateway
    signal KILL meshnet-agent gateway
    within 5 gone gateway
    ! as_before gateway >/dev/null || fail 'there should be leftovers'
    mv "$dir/gateway.log" "$dir/gateway-3.log"
    cp "$dir/gateway/agent.toml" "$dir/gateway/with-lan.toml"
    unpublish
    start_agents gateway
    as_before gateway || fail 'not as before'
    echo 'exactly as before, while it runs'

    echo '--- 4. Its terminal is closed (SIGHUP)'
    stop_agents gateway
    cp "$dir/gateway/with-lan.toml" "$dir/gateway/agent.toml"
    mv "$dir/gateway.log" "$dir/gateway-4.log"
    start_agents gateway
    signal HUP meshnet-agent gateway
    hears 5 gateway 'stopped'
    within 5 gone gateway
    as_before gateway || fail 'not as before'
    echo 'it stopped, and everything is as before'
    in_ns gateway nohup "$agent" run "$dir/gateway/agent.toml" --socket "$dir/gateway/agent.sock" >"$dir/gateway.log" 2>&1 &
    hears 5 gateway 'ready:'
    signal HUP meshnet-agent gateway
    within 30 ask laptop 192.168.10.50 8000 hello
    ask laptop 192.168.10.50 8000 'started with nohup' | quote
    stop_agents gateway laptop
    as_before gateway || fail 'not as before'
}
# Its threads end one after the other, so ask for what it held.
gone() { ! in_ns "$1" ss -Hulpn 'sport = :41000' | grep -q . && ! in_ns "$1" ip link show meshnet0; }

# --------------------------------------------- other programs with their own rules

neighbours() {
    make_internet others
    # Port 8080 of the gateway is a program in a container, see below.
    { rule laptop gateway tcp/8080; rule laptop 192.168.10.10 tcp/8080; rule gateway laptop tcp/8000; } |
        tee -a "$dir/laptop/agent.toml" >>"$dir/gateway/agent.toml"
    serve laptop 0.0.0.0 8000
    start_agents gateway laptop
    within 15 ask laptop 192.168.10.50 8000 hello

    echo '--- 1. A firewall like the one of Docker starts: it drops what it does not know'
    in_ns gateway iptables -P FORWARD DROP
    in_ns gateway iptables -N DOCKER-USER
    in_ns gateway iptables -A FORWARD -j DOCKER-USER
    no_answer laptop 192.168.10.50 8000
    hears 10 gateway 'drops everything we forward'
    echo 'the gateway says:'
    grep -A 2 'drops everything we forward' "$dir/gateway.log" | quote
    echo 'exactly these commands are run:'
    grep '^    iptables' "$dir/gateway.log" >"$dir/advice"
    in_ns gateway bash -e "$dir/advice"
    ask laptop 192.168.10.50 8000 'and now' | quote
    hears 10 gateway 'no other firewall stops'
    echo 'Docker also gives port 8080 to a container. (Here that is the machine in the second network.)'
    in_ns gateway sysctl -qw net.ipv4.conf.gw7two.forwarding=1
    in_ns gateway iptables -A FORWARD -i gw7two -j ACCEPT
    in_ns gateway iptables -t nat -A PREROUTING ! -i gw7two -p tcp --dport 8080 -j DNAT --to-destination 172.30.0.2:8000
    in_ns gateway iptables -t nat -A POSTROUTING -s 172.30.0.0/24 ! -o gw7two -j MASQUERADE
    ask laptop 10.77.0.10 8080 'to the virtual address' >"$dir/container" || fail 'the container cannot be reached'
    quote <"$dir/container"
    echo 'but not at the address in the published network, and the container begins nothing in the mesh:'
    local jobs=() job
    no_answer laptop 192.168.10.10 8080 & jobs+=($!)
    no_answer other 10.77.0.2 8000 & jobs+=($!)
    for job in "${jobs[@]}"; do wait "$job" || exit 1; done

    echo '--- 2. Somebody deletes all rules of the computer (nft flush ruleset)'
    in_ns gateway nft flush ruleset
    hears 10 gateway 'They are back'
    grep 'They are back' "$dir/gateway.log" | quote
    ask laptop 192.168.10.50 8000 'and now' | quote

    echo '--- 3. Somebody switches forwarding on for the whole computer, and we stop'
    in_ns gateway sysctl -w net.ipv4.ip_forward=1 | quote
    within 10 guard_is_gone
    in_ns camera ip route add 172.30.0.0/24 via 192.168.10.10
    echo 'from now on the camera may use it as a router, as it could without us:'
    ask camera 172.30.0.2 8000 'may I' | quote
    echo 'but not to pass for the laptop, whose packets the gateway sends on under its own name:'
    capture printer gw7eth
    in_ns camera ip address add 10.77.0.2/32 dev lo
    in_ns camera ip route add 192.168.10.51 via 192.168.10.10 src 10.77.0.2
    no_answer camera 192.168.10.51 8000
    in_ns gateway ping -c 1 -W 2 192.168.10.51 >/dev/null
    within 3 grep -q 'ICMP echo reply' "$dir/printer.packets"
    echo "packets seen by the printer: $(seen printer Flags)"
    [ "$(seen printer Flags)" = 0 ] || fail 'the camera passed for the laptop'
    stop_agents gateway laptop
    ask camera 172.30.0.2 8000 'still' | quote
    [ -z "$(in_ns gateway nft list ruleset)" ] || fail 'rules left behind'
}
guard_is_gone() {
    local rules
    rules=$(in_ns gateway nft list chain ip meshnet forward) || return 1
    ! grep -q '^\s*iifname "gw7eth"' <<<"$rules"
}

# --------------------------------------------- many restarts and kills at bad moments

# begin NAME: an agent on the gateway. Its process id is in $pid.
begin() {
    : >"$dir/$1.log"
    (exec ip netns exec "$net-gateway" setsid "$agent" run "$dir/gateway/agent.toml" \
        --socket "$dir/gateway/agent.sock") >"$dir/$1.log" 2>&1 &
    pid=$!
}
end() { kill "-$1" "$pid"; wait "$pid" 2>/dev/null || true; }
alive() { kill -0 "$1" 2>/dev/null; }
# The socket for `meshnet status` goes with the card from one agent to the next.
had_its_socket() {
    ! said gateway 'will not work' 1 || fail "$(grep 'will not work' "$dir/gateway.log")"
    [ ! -e "$dir/gateway/agent.sock" ] || fail 'the agent left its socket behind'
}
random_pause() { sleep "0.0$((RANDOM % 10))$((RANDOM % 10))"; }
one_internet() { # one_internet NAME [everywhere]
    make_internet "$1"
    [ "${2:-}" != everywhere ] || in_ns gateway sysctl -qw net.ipv4.ip_forward=1
    state_of gateway >"$dir/gateway.before"
}

kills() { # kills NUMBER [everywhere]: at any moment of the start, and then a clean run
    one_internet "kills${2:-}" "${2:-}"
    local i left=0
    for i in $(seq "$1"); do
        begin killed
        random_pause
        end KILL
        as_before gateway >/dev/null || left=$((left + 1))
        begin gateway
        hears 6 gateway 'ready:'
        end TERM
        as_before gateway || fail "not as before after kill $i"
        had_its_socket
    done
    echo "$1 kills; $left of them left changes behind; after the next start and stop everything was as before"
    [ "$left" -gt 0 ] || fail 'no kill came at a bad moment'
}

restarts() { # restarts NUMBER: the next one starts while the last one is still busy
    one_internet restarts
    local i old waited=0
    for i in $(seq "$1"); do
        begin first
        hears 6 first 'ready:'
        old=$pid
        kill -TERM "$old"
        : >"$dir/gateway.log"
        until said gateway 'ready:' 1; do # it may still hold the UDP port
            begin gateway
            until said gateway 'ready:' 1 || ! alive "$pid"; do sleep 0.002; done
        done
        wait "$old" 2>/dev/null || true
        ! said gateway 'Waiting for it' 1 || waited=$((waited + 1))
        in_ns gateway nft list table ip meshnet >/dev/null || fail "restart $i: no rules"
        [ "$(in_ns gateway cat /proc/sys/net/ipv4/conf/gw7eth/forwarding)" = 1 ] || fail "restart $i: no forwarding"
        if [ $((i % 3)) = 0 ]; then
            end KILL
            begin gateway
            hears 6 gateway 'ready:'
        fi
        end TERM
        as_before gateway || fail "not as before after restart $i"
        had_its_socket
    done
    echo "$1 restarts, each new agent complete; $waited of them had to wait for the old one"
}

ctrl_c() { # ctrl_c NUMBER: held down, so that it reaches every program of the terminal
    one_internet ctrlc
    local i
    for i in $(seq "$1"); do
        begin gateway
        hears 6 gateway 'ready:'
        while kill -INT "-$pid" 2>/dev/null; do sleep 0.01; done
        wait "$pid" 2>/dev/null || true
        ! said gateway 'could not' 1 || fail "$(grep 'could not' "$dir/gateway.log")"
        as_before gateway || fail "not as before after stop $i"
    done
    echo "$1 stops with Ctrl-C held down, everything as before"
}

# ------------------------------------------------------------------------ main

case "${1:-}" in
    '') jobs_to_run=(story same_addresses killed neighbours) ;;
    restarts) jobs_to_run=('kills 80' 'kills 80 everywhere' 'restarts 60' 'ctrl_c 40') ;;
    *) echo "usage: demo.sh [restarts]"; exit 2 ;;
esac
echo 'building...'
cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-agent -p meshnet-relay
agent=$CARGO_TARGET_DIR/debug/meshnet-agent relay=$CARGO_TARGET_DIR/debug/meshnet-relay

declare -A titles=(
    [story]='One service on one machine, and nothing else'
    [same_addresses]='The laptop is at home, where the addresses are the same'
    [killed]='The gateway is killed'
    [neighbours]='Other programs change rules on the gateway'
    ['kills 80']='Killed at any moment'
    ['kills 80 everywhere']='Killed at any moment, on a computer that forwards anyway'
    ['restarts 60']='Restarted in a hurry'
    ['ctrl_c 40']='Ctrl-C held down'
)
begin=$(uptime_ms)
echo "running: ${jobs_to_run[*]} ..."
declare -A job
for name in "${jobs_to_run[@]}"; do
    # The words of a name are a function and its arguments.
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
echo "done in $((($(uptime_ms) - begin) / 1000)) s"
exit "$failed"
