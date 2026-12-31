#!/usr/bin/env bash
# The real control server, curl as the admin, and small example programs as devices.
#
#   admin (curl) ----+
#   laptop ----------+--- meshnet-control on 127.0.0.1:8070 --- control.db
#   desk ------------+
#   guest -----------+
#
# usage: demo.sh          the story (a few seconds after the build)
#        demo.sh stress   a device written in Python from the contract alone; a full disk; and
#                         everybody at once (less than a minute; needs python3-cryptography)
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
url=http://127.0.0.1:8070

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
    answer=$(in_ns curl -s -X "$1" -H "@$work/admin.header" -w '\n%{http_code}' \
        ${3:+-d "$3"} "$url/v1/admin/$2")
    status=${answer##*$'\n'} answer=${answer%$'\n'*}
}
expect() { [ "$status" = "$1" ] || fail "expected status $1, got $status: $answer"; }
of() { python3 -c "import json, sys; d = json.load(sys.stdin); print($1)"; } # of PYTHON <JSON
false_clock=()
start_server() {
    : >"$work/server.log"
    # Not through in_ns: $! would be a shell around the server, and killing that is no test.
    ip netns exec "$ns" env "${false_clock[@]}" "$control" run "$work/control" >"$work/server.log" 2>&1 9>&- &
    server=$!
    wait_for 5 'devices join with' "$work/server.log"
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
sed -i -e 's/^# \(stun_server\|relay\) =/\1 =/' -e 's/^listen = .*/listen = "0.0.0.0:8070"/' "$work/control/control.toml"
"$control" run "$work/control" 2>"$work/refused.txt" && fail 'it should refuse'
sed -i 's/^listen = .*/listen = "127.0.0.1:8070"/' "$work/control/control.toml"
echo "asked to listen for everybody, it says:"
sed 's/^/  /' "$work/refused.txt"
start_server
ip netns exec "$ns" tcpdump -Z root -U -n -s 0 -i lo -w "$work/all.pcap" 'tcp port 8070' 2>"$work/tcpdump.txt" 9>&- &
capture=$!
wait_for 5 'listening on' "$work/tcpdump.txt"
join=$(sed -n 's/^devices join with //p' "$work/server.log")
server_key=${join#*#}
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
ask() { in_ns curl -s -H "$1" "$url$2" -o "$work/answer" -w '%{http_code}'; }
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
# hammer.sh URL HEADER_FILE FIRST_PORT CONFIRMED_FILE: adds rules until the server is gone.
port=$3
while code=$(curl -s -o /dev/null -w '%{http_code}' -H "@$2" \
    -d "{\"source\": 1, \"destination\": 2, \"service\": \"udp/$port\"}" "$1/v1/admin/rules"); do
    [ "$code" != 201 ] || echo "$port" >>"$4"
    port=$((port + 1))
done
BASH
: >"$work/confirmed"
for round in 1 2 3; do
    hammers=()
    for worker in 1 2 3 4 5 6; do
        in_ns bash "$work/hammer.sh" "$url" "$work/admin.header" $((round * 10000 + worker * 1000)) "$work/confirmed" 9>&- &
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

echo '--- 9. A recorded request, and a clock that goes wrong for a while'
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

echo '--- 10. The log'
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

echo '--- 11. What could somebody on the way read?'
kill -INT "$capture"
wait "$capture" || true
wait_for 5 'dropped by kernel' "$work/tcpdump.txt"
grep -q '^0 packets dropped by kernel' "$work/tcpdump.txt" || fail 'the capture is incomplete'
python3 - "$work" "$token" <<'PYTHON' || fail 'a secret key was on the wire'
import base64, sqlite3, sys
work, token = sys.argv[1:]
capture = open(f"{work}/all.pcap", "rb").read()
secrets = [sqlite3.connect(f"{work}/control/control.db").execute("SELECT server_secret FROM network").fetchone()[0]]
for name in "laptop", "desk", "guest", "new":
    secrets.append(bytes.fromhex(open(f"{work}/{name}/path.key").read()))
    secrets.append(base64.b64decode(open(f"{work}/{name}/tunnel.key").read()))
found = sum(capture.count(form) for s in secrets for form in (s, s.hex().encode(), base64.b64encode(s)[:42]))
print(f"  in {len(capture)} recorded bytes: secret keys {found} times, the admin token {capture.count(token.encode())} times")
print("  The token is the reason why this server must stay on 127.0.0.1 until it has TLS.")
sys.exit(found != 0 or capture.count(token.encode()) == 0)
PYTHON
echo 'RESULT: PASS'
