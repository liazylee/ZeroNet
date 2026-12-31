#!/usr/bin/env bash
# The real control server, curl as the admin, and small example programs as devices. All of
# them speak TLS.
#
#   admin (curl) ----+
#   laptop ----------+--- meshnet-control on 127.0.0.1:8070 --- control.db
#   desk ------------+
#   guest -----------+
#
# usage: demo.sh          the story (a few seconds after the build)
#        demo.sh stress   a device written in Python from the contract alone; a full disk; a
#                         thousand silent strangers; and everybody at once (less than a minute; needs python3-cryptography)
#
# Run as root in the lab (tests/network-lab/run.sh control). Everything happens on the
# loopback card of a network namespace of its own. Everything it creates starts with "ct6" and
# is removed at the end, also after Ctrl-C.
set -euo pipefail

mode=${1:-story}
case "$mode" in story | stress) ;; *) echo "usage: demo.sh [stress]"; exit 2 ;; esac
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
[ "$(id -u)" = 0 ] || { echo "this needs root. Without it: tests/network-lab/run.sh control"; exit 1; }
export PATH="$PATH:/root/.cargo/bin"
command -v cargo >/dev/null || { echo "root has no Rust. Use tests/network-lab/run.sh control instead"; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/root/meshnet-target}"
ns=ct6-demo
# The server's certificate says "meshnet", wherever it runs. server.curl says where that is.
url=https://meshnet

exec 9>/run/ct6-demo.lock
flock -n 9 || { echo "another copy of this demo is running"; exit 1; }

remove_namespace() {
    local try
    ip netns list | grep -q "^$ns\b" || return 0
    for try in $(seq 100); do # until it is really gone
        ip netns pids "$ns" | xargs -r kill -9 2>/dev/null || true
        [ -n "$(ip netns pids "$ns")" ] || break
        sleep 0.05
    done
    ip netns delete "$ns"
}
clean_up() {
    trap - EXIT
    trap '' INT TERM # An impatient second Ctrl-C must not stop the cleaning.
    { remove_namespace; wait; } 2>/dev/null || true
    rm -rf "$work"
}
umask 077
work=$(mktemp -d /tmp/ct6-demo.XXXXXX)
trap clean_up EXIT
trap 'exit 130' INT TERM
remove_namespace

echo "building..."
[ -n "${MESHNET_BUILT:-}" ] || cargo build --quiet --manifest-path "$repo/Cargo.toml" -p meshnet-control --bins --examples
control=$CARGO_TARGET_DIR/debug/meshnet-control device=$CARGO_TARGET_DIR/debug/examples/device

# ---------------------------------------------------------------- small helpers

in_ns() { ip netns exec "$ns" "$@"; }
fail() {
    echo "FAILED: $*"
    tail -n 5 "$work"/*.log | cut -c1-200
    echo "RESULT: FAIL"
    exit 1
}
# Uptime, not the time of day: WSL sometimes corrects the latter by seconds.
uptime_ms() { local up; read -r up _ </proc/uptime; echo "${up/./}0"; }
wait_for() { # wait_for SECONDS TEXT FILE
    local end=$(($(uptime_ms) + $1 * 1000))
    until grep -q -- "$2" "$3" 2>/dev/null; do
        [ "$(uptime_ms)" -lt "$end" ] || fail "no '$2' in $(basename "$3") after $1 s"
        sleep 0.01
    done
}
# admin METHOD PAGE [JSON]: the answer goes to $answer, the status to $status. curl reads the
# token from a file, because every user of a computer can see the arguments of programs.
admin() {
    answer=$(in_ns curl -K "$work/server.curl" -X "$1" -H "@$work/admin.header" -w '\n%{http_code}' \
        ${3:+-d "$3"} "$url/v1/admin/$2") || fail "curl got no answer from admin/$2"
    status=${answer##*$'\n'} answer=${answer%$'\n'*}
}
expect() { [ "$status" = "$1" ] || fail "expected status $1, got $status: $answer"; }
of() { python3 -c "import json, sys; d = json.load(sys.stdin); print($1)"; } # of PYTHON <JSON
false_clock=()
start_server() {
    : >"$work/server.log"
    # Not through in_ns: $! would be a shell around the server, and killing that is no test.
    ip netns exec "$ns" env "${false_clock[@]}" "$control" run "$work/control" "$@" >"$work/server.log" 2>&1 9>&- &
    server=$!
    wait_for 5 'devices join with' "$work/server.log"
}
start_capture() { # start_capture FILE
    ip netns exec "$ns" tcpdump -Z root -U -n -s 0 -i lo -w "$work/$1" 'tcp port 8070' 2>"$work/tcpdump.txt" 9>&- &
    capture=$!
    wait_for 5 'listening on' "$work/tcpdump.txt"
}
stop_capture() {
    sleep 1.2 # tcpdump gets the packets with up to a second's delay
    kill -INT "$capture"
    wait "$capture" || true
    wait_for 5 'dropped by kernel' "$work/tcpdump.txt"
    grep -q '^0 packets dropped by kernel' "$work/tcpdump.txt" || fail 'the capture is incomplete'
}
watch_as() { in_ns "$device" "$work/$1" watch "$join" >"$work/$1.log" 2>&1 9>&- & }
newest() { tail -n 1 "$work/$1.log" | sed "s/^\[ *[0-9.]*s\]/  $1 heard:/"; }

ip netns add "$ns"
ip -n "$ns" link set lo up

if [ "$mode" = stress ]; then
    mkdir "$work/stress"
    # Its own view of the mounted disks as well, for the one that gets full.
    result=PASS
    in_ns unshare -m python3 "$here/stranger.py" "$control" "$work/stress" || result=FAIL
    echo "RESULT: $result"
    [ "$result" = PASS ]
    exit
fi

# ------------------------------------------------------------------- the story

echo '--- 1. A new network'
token=$("$control" init "$work/control" home 10.77.0.0/24 2>"$work/init.txt")
echo "authorization: Bearer $token" >"$work/admin.header"
echo "the admin token: ${token:0:22}... (${#token} characters, shown once)"
grep -q "$token" -r "$work/control" && fail 'the token is stored somewhere'
# The examples in the file it made: a STUN server, and a relay with its fingerprint.
sed -i 's/^# \(stun_server\|relay\) =/\1 =/' "$work/control/control.toml"
start_server
start_capture with-tls.pcap
# The admin needs a copy of the certificate, and accepts no other key than the one in it.
cp "$work/control/tls.crt" "$work/admin.crt"
openssl x509 -in "$work/admin.crt" -pubkey -noout >"$work/admin.pub"
printf '%s\n' silent "cacert = \"$work/admin.crt\"" "pinnedpubkey = \"$work/admin.pub\"" \
    'connect-to = "::127.0.0.1:8070"' >"$work/server.curl"
join=$(sed -n 's/^devices join with //p' "$work/server.log")
server_key=${join#*#} server_key=${server_key%%,*}
cat "$work/server.log"

echo '--- 2. Two devices ask to join'
for name in laptop desk; do
    in_ns "$device" "$work/$name" register "$join" "$name"
    echo "  $name shows on its own screen: $("$device" "$work/$name" fingerprint)"
    watch_as "$name"
    wait_for 5 'refused, pending' "$work/$name.log"
    newest "$name"
done
admin GET 'devices?state=pending'
echo 'the admin sees:'
of '"\n".join("  {id}  {name:7} {state}  {fingerprint}".format(**x) for x in d["devices"])' <<<"$answer"

echo '--- 3. The admin compares the fingerprints and approves'
admin POST devices/1/approve '{"fingerprint": "0000-1111-2222-3333-4444"}'
expect 409
echo "a wrong fingerprint: $status $(of 'd["error"]' <<<"$answer")"
for id in 1 2; do
    name=$(sed -n "${id}p" <<<$'laptop\ndesk')
    admin POST "devices/$id/approve" "{\"fingerprint\": \"$("$device" "$work/$name" fingerprint)\"}"
    expect 200
    echo "$name: $status, address $(of 'd["address"]' <<<"$answer")"
    wait_for 5 'I am' "$work/$name.log"
done
in_ns "$device" "$work/guest" register "$join" guest >/dev/null
admin POST devices/3/approve "{\"fingerprint\": \"$("$device" "$work/guest" fingerprint)\"}"
expect 200
watch_as guest

echo '--- 4. One rule. Both devices are already waiting for news'
wait_for 5 'version 5' "$work/laptop.log"
wait_for 5 'version 5' "$work/desk.log"
began=$(uptime_ms)
admin POST rules '{"source": 1, "destination": 2, "service": "tcp/443"}'
expect 201
echo "the admin gets: $answer"
wait_for 5 'version 6' "$work/laptop.log"
wait_for 5 'version 6' "$work/desk.log"
echo "both know after $(($(uptime_ms) - began)) ms:"
wait_for 5 'version 6' "$work/guest.log"
for name in laptop desk guest; do newest "$name"; done
grep -q 'peers: \[\]; rules: \[\]' <(newest guest) || fail 'the guest should know nobody'
echo "everybody is also told how to find and recognise the relay:"
of '"  {address}, tls: {tls}".format(**d["relay"])' <"$work/desk/snapshot.json"

echo '--- 5. Requests that are not genuine'
# curl sends what somebody recorded. ask HEADER PAGE
ask() { in_ns curl -K "$work/server.curl" -H "$1" "$url$2" -o "$work/answer" -w '%{http_code}'; }
word() { of 'd.get("error", "a snapshot")' <"$work/answer"; }
recorded=$(in_ns "$device" "$work/desk" header "$join")
code=$(ask "$recorded" /v1/device/snapshot)
echo "a genuine request:              $code $(word)"
[ "$code" = 200 ] || fail 'a genuine request was refused'
code=$(ask "$recorded" /v1/device/snapshot)
echo "the same one again:             $code $(word)"
[ "$code $(word)" = '401 repeated' ] || fail 'a repeated request was accepted'
code=$(ask "$(in_ns "$device" "$work/desk" header "$join")" '/v1/device/snapshot?after=0000000000000000.1')
echo "a genuine one, page changed:    $code $(word)"
[ "$code $(word)" = '401 signature' ] || fail 'a changed request was accepted'
code=$(ask "$(in_ns "$device" "$work/stranger" header "$join")" /v1/device/snapshot)
echo "a stranger's:                   $code $(word)"
[ "$code $(word)" = '403 not_registered' ] || fail 'a stranger was let in'
code=$(ask 'authorization: Bearer meshnet-admin-0000' /v1/admin/devices)
echo "the admin's page, wrong token:  $code $(word)"
[ "$code" = 401 ] || fail 'a wrong token was accepted'

echo '--- 6. OpenSSL, which shares no code with us, checks the signature on the snapshot of desk'
python3 - "$work" "$server_key" <<'PYTHON'
import base64, sys
work, key = sys.argv[1:]
document = open(f"{work}/desk/snapshot.json", "rb").read()
signature = base64.b64decode(open(f"{work}/desk/snapshot.sig").read())
open(f"{work}/key.der", "wb").write(bytes.fromhex("302a300506032b6570032100" + key))
open(f"{work}/signature", "wb").write(signature)
open(f"{work}/good", "wb").write(b"MeshNet snapshot v1\0" + document)
open(f"{work}/bad", "wb").write(b"MeshNet snapshot v1\0" + document.replace(b"tcp/443", b"tcp/444"))
PYTHON
for which in good bad; do
    result=$(openssl pkeyutl -verify -pubin -keyform DER -inkey "$work/key.der" -rawin \
        -in "$work/$which" -sigfile "$work/signature" 2>&1 | head -n 1 || true)
    echo "  $([ $which = good ] && echo 'as received:           ' || echo 'one digit of 443 changed:') $result"
    [ "$which" = bad ] || [[ $result == *Success* ]] || fail 'the signature is wrong'
    [ "$which" = good ] || [[ $result == *Fail* ]] || fail 'the signature proves nothing'
done

echo '--- 7. kill -9 in the middle of many changes, three times'
cat >"$work/hammer.sh" <<'BASH'
# hammer.sh URL FOLDER FIRST_PORT: adds rules until the server is gone.
port=$3
while code=$(curl -K "$2/server.curl" -o /dev/null -w '%{http_code}' -H "@$2/admin.header" \
    -d "{\"source\": 1, \"destination\": 2, \"service\": \"udp/$port\"}" "$1/v1/admin/rules"); do
    [ "$code" != 201 ] || echo "$port" >>"$2/confirmed"
    port=$((port + 1))
done
BASH
: >"$work/confirmed"
for round in 1 2 3; do
    hammers=()
    for worker in 1 2 3 4 5 6; do
        in_ns bash "$work/hammer.sh" "$url" "$work" $((round * 10000 + worker * 1000)) 9>&- &
        hammers+=($!)
    done
    until [ "$(wc -l <"$work/confirmed")" -ge $((round * 150)) ]; do sleep 0.01; done
    kill -9 "$server"
    wait "$server" "${hammers[@]}" 2>/dev/null || true
    start_server
    # Not our own program: Python reads the database file.
    python3 - "$work" "$round" <<'PYTHON' || fail 'the database is not what was confirmed'
import sqlite3, sys
work, round = sys.argv[1:]
db = sqlite3.connect(f"file:{work}/control/control.db?mode=ro", uri=True)
one = lambda sql: db.execute(sql).fetchone()[0]
confirmed = {int(line) for line in open(f"{work}/confirmed")}
stored = {int(s[4:]) for s, in db.execute("SELECT service FROM rule WHERE service LIKE 'udp/%'")}
logged = one("SELECT count(*) FROM audit WHERE action = 'rule added'")
version, steps = one("SELECT version FROM network"), one("SELECT max(version) FROM audit")
print(f"  round {round}: {len(confirmed)} rules confirmed, {len(confirmed - stored)} of them lost;"
      f" {len(stored - confirmed)} written but not confirmed in time; file check: {one('PRAGMA integrity_check')}")
assert confirmed <= stored and logged == len(stored) + 1 and version == steps
assert one("PRAGMA integrity_check") == "ok"
PYTHON
done
version=$(python3 -c "import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute('SELECT version FROM network').fetchone()[0])" "$work/control/control.db")
wait_for 10 "version $version:" "$work/laptop.log"
wait_for 10 "version $version:" "$work/desk.log"
echo "  both devices found the server again and have version $version"

echo '--- 8. The laptop is stolen. The admin removes it while both devices wait for news'
began=$(uptime_ms)
admin DELETE devices/1
expect 200
wait_for 5 'refused, removed' "$work/laptop.log"
wait_for 5 "version $((version + 1)):" "$work/desk.log"
echo "both know after $(($(uptime_ms) - began)) ms:"
newest laptop
newest desk
in_ns "$device" "$work/new" register "$join" new-laptop >/dev/null
admin POST devices/4/approve "{\"fingerprint\": \"$("$device" "$work/new" fingerprint)\"}"
expect 200
echo "the next device gets $(of 'd["address"]' <<<"$answer"), not 10.77.0.2, which rests for a day"
[ "$(of 'd["address"]' <<<"$answer")" = 10.77.0.5 ] || fail 'the address was given out again'

echo '--- 9. A camera that cannot run MeshNet. The desk stands beside it and becomes the gateway'
admin POST rules '{"source": 3, "destination": {"gateway": 2, "prefix": "192.168.10.50"}, "service": "tcp/443"}'
expect 409
echo "a rule before the network is published: $status $(of 'd["error"]' <<<"$answer")"
admin POST published '{"gateway": 2, "prefix": "192.168.10.0/24"}'
expect 201
echo "the admin gets: $answer"
admin POST published '{"gateway": 3, "prefix": "192.168.10.128/25"}'
expect 409
echo "a part of it behind somebody else:      $status $(of 'd["error"]' <<<"$answer")"
admin POST rules '{"source": 3, "destination": {"gateway": 2, "prefix": "192.168.10.50"}, "service": "tcp/443"}'
expect 201
echo "the admin gets: $answer"
wait_for 5 'desk tcp/443' "$work/guest.log"
wait_for 5 'guest -> 192.168.10.50/32' "$work/desk.log"
newest desk
newest guest
grep -q '192\.168\.10\.0' "$work/guest/snapshot.json" && fail 'the guest was told how large the network is'
echo '  (the guest is not told that there is more than this one machine)'
echo 'the desk no longer leads there:'
admin DELETE published/1
expect 200
echo "the admin gets: $answer"
admin GET status
version=$(of 'd["version"]' <<<"$answer")
wait_for 5 "version $version:" "$work/desk.log"
wait_for 5 "version $version:" "$work/guest.log"
newest desk
newest guest
grep -q 'peers: \[\]; rules: \[\]' <(newest guest) || fail 'the guest still has the rule'

echo '--- 10. A recorded request, and a clock that goes wrong for a while'
# Only the server sees the false clock, through a small library that adds some seconds.
cat >"$work/clock.c" <<'C'
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
int clock_gettime(clockid_t id, struct timespec *time) {
    int result = syscall(SYS_clock_gettime, id, time);
    FILE *file = id == CLOCK_REALTIME ? fopen(getenv("CT6_WRONG_BY"), "r") : NULL;
    long seconds = 0;
    if (file && fscanf(file, "%ld", &seconds) == 1) time->tv_sec += seconds;
    if (file) fclose(file);
    return result;
}
C
gcc -shared -fPIC -o "$work/clock.so" "$work/clock.c"
wrong_by() { echo "$1" >"$work/wrong-by.new"; mv "$work/wrong-by.new" "$work/wrong-by"; }
clock_error() { # What the server writes into a snapshot, against the right clock.
    in_ns "$device" "$work/desk" header "$join" >"$work/header"
    ask "$(cat "$work/header")" /v1/device/snapshot >/dev/null
    echo $(($(of 'd["issued_at"]' <"$work/answer") - $(date +%s)))
}
wrong_by 0
kill "$server"
wait "$server" || true
false_clock=(CT6_WRONG_BY="$work/wrong-by" LD_PRELOAD="$work/clock.so")
start_server
recorded=$(in_ns "$device" "$work/desk" header "$join")
code=$(ask "$recorded" /v1/device/snapshot)
echo "a request is recorded on the way:             $code $(word)"
[ "$code" = 200 ] || fail 'a genuine request was refused'
wrong_by 300
ahead=$(clock_error)
code=$(ask "$recorded" /v1/device/snapshot)
echo "the clock is $ahead s ahead, the same again:     $code $(word)"
[ "$ahead" -gt 290 ] || fail 'the false clock has no effect'
[ "$code" = 401 ] || fail 'a repeated request was accepted'
wrong_by 0
ahead=$(clock_error)
code=$(ask "$recorded" /v1/device/snapshot)
echo "somebody sets it back, the same again:        $code $(word)"
[ "$ahead" -lt 10 ] || fail 'the clock was not set back'
[ "$code" = 401 ] || fail 'a repeated request was accepted'

echo '--- 11. The log'
admin GET audit
of '"\n".join("  {version:4}  {actor:8}  {action}: {detail}".format(**x) for x in d["entries"][:4])' <<<"$answer"
echo '  ...'
python3 - "$work/control/control.db" <<'PYTHON'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
for row in db.execute("SELECT version, actor, action, detail FROM audit ORDER BY id LIMIT 7"):
    print("  {:4}  {:8}  {}: {}".format(*row))
for attempt in "DELETE FROM audit", "UPDATE audit SET actor = 'nobody'":
    try:
        db.execute(attempt)
        sys.exit("the log can be changed")
    except sqlite3.IntegrityError as error:
        print(f"  {attempt}: {error}")
PYTHON

echo '--- 12. What could somebody on the way read?'
stop_capture
false_clock=()
# The same search in a recording without TLS. If it found nothing there, it would be no good.
kill "$server"
wait "$server" || true
start_server --listen-without-encryption
start_capture without-tls.pcap
in_ns curl -s -H "@$work/admin.header" http://127.0.0.1:8070/v1/admin/devices >/dev/null
in_ns "$device" "$work/desk" header "$(sed -n 's/^devices join with //p' "$work/server.log")" >/dev/null
stop_capture
python3 - "$work" "$token" <<'PYTHON' || fail 'something could be read, or the search does not work'
import base64, sqlite3, sys
work, token = sys.argv[1:]
keys = [sqlite3.connect(f"{work}/control/control.db").execute("SELECT server_secret FROM network").fetchone()[0]]
for name in "laptop", "desk", "guest", "new":
    keys.append(bytes.fromhex(open(f"{work}/{name}/path.key").read()))
    keys.append(base64.b64decode(open(f"{work}/{name}/tunnel.key").read()))
found = {}
for which in "with-tls", "without-tls":
    data = open(f"{work}/{which}.pcap", "rb").read()
    secret = sum(data.count(form) for s in keys for form in (s, s.hex().encode(), base64.b64encode(s)[:42]))
    found[which] = [data.count(token.encode()), data.count(b"10.77.0."), secret]
    print(f"  {which + ',':12} {len(data):6} bytes: the admin token {found[which][0]} times,"
          f" virtual addresses {found[which][1]} times, secret keys {secret} times")
sys.exit(found["with-tls"] != [0, 0, 0] or found["without-tls"][0] == 0 or found["without-tls"][1] == 0 or found["without-tls"][2] != 0)
PYTHON

echo '--- 13. Somebody on the way plays the server'
echo "The certificate says \"meshnet\", and an authority that the admin's computer trusts signed it."
kill "$server"
wait "$server" || true
start_server
new_key=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes)
openssl req -x509 "${new_key[@]}" -days 30 -subj /CN=authority -keyout "$work/ca.key" -out "$work/ca.crt" 2>/dev/null
openssl req "${new_key[@]}" -subj /CN=meshnet -keyout "$work/false.key" 2>/dev/null |
    openssl x509 -req -days 30 -CA "$work/ca.crt" -CAkey "$work/ca.key" \
        -extfile <(echo subjectAltName=DNS:meshnet) -out "$work/false.crt" 2>/dev/null
# Only this one program sees the additional authority.
admin_computer() {
    in_ns unshare -m bash -c 'mount -t tmpfs none /etc/ssl/certs && cp "$1" "/etc/ssl/certs/$2.0" && shift 2 && exec "$@"' \
        - "$work/ca.crt" "$(openssl x509 -in "$work/ca.crt" -hash -noout)" "$@"
}
: >"$work/heard"
# Shares no code with us. Passes everything on to the real server, and reads along.
in_ns python3 "$repo/apps/relay/lab/attacker.py" intercept 8071 127.0.0.1:8070 \
    "$work/false.crt" "$work/false.key" "$work/heard" 2>/dev/null 9>&- &
wait_for 5 listening "$work/heard"
heard() { # what the attacker got since the last time
    python3 - "$work/heard" <<'PYTHON'
import sys
lines = [line.split() for line in open(sys.argv[1])]
text = b"".join(bytes.fromhex(line[2]) for line in lines if line[0] == "read")
count = lambda word: sum(line[0] == word for line in lines)
print(f"{count('accepted')} connections accepted, {count('refused')} refused, {len(text)} bytes read,",
      f"the admin token {text.count(b'Bearer meshnet-admin-')} times, virtual addresses {text.count(b'10.77.0.')} times")
PYTHON
    : >"$work/heard"
}
through_attacker=${join/:8070#/:8071#}
in_ns "$device" "$work/desk" header "$through_attacker" >/dev/null 2>"$work/refusal" && fail 'the device spoke to the attacker'
echo "desk says: $(sed 's/^error: //' "$work/refusal" | cut -c1-89)..."
code=0
sed 's/:8070/:8071/' "$work/server.curl" >"$work/attacker.curl"
admin_computer curl -K "$work/attacker.curl" -S -H "@$work/admin.header" "$url/v1/admin/devices" \
    >/dev/null 2>"$work/refusal" || code=$?
echo "the admin's $(head -n 1 "$work/refusal")"
[ "$code" = 90 ] || fail 'curl spoke to the attacker'
wait_for 5 refused "$work/heard"
sleep 0.2
result=$(heard)
echo "the attacker: $result"
[[ $result == *' 0 bytes read, the admin token 0 times'* ]] || fail 'the attacker got something'
echo 'the same if curl is given the certificate only, and not its key:'
sed -i '/^pinnedpubkey/d' "$work/attacker.curl"
admin_computer curl -K "$work/attacker.curl" -H "@$work/admin.header" "$url/v1/admin/devices" >/dev/null || true
sleep 0.2
result=$(heard)
echo "the attacker: $result"
[[ $result != *'token 0 times'* ]] || fail 'the attacker does not work, so this proves nothing'
echo 'the same with the fingerprint of the attacker in the join line:'
false=$(openssl x509 -in "$work/false.crt" -outform DER | sha256sum | cut -d' ' -f1)
in_ns "$device" "$work/desk" header "${through_attacker%%,*},sha256:$false" >/dev/null
sleep 0.2
result=$(heard)
echo "the attacker: $result"
[[ $result != *' 0 bytes'* && $result != *'addresses 0 times' ]] || fail 'the attacker does not work, so this proves nothing'
echo 'RESULT: PASS'
