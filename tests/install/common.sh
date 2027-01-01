# What macos.sh and linux.sh share. They read this with `.` after they have set `here`, `programs`
# and `logs`. They define `meshnet`, the command that they try.
# shellcheck shell=bash disable=SC2154
wrong=0
why=''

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
# The same, and nothing after it makes sense without it. Each later check would wait in vain.
must() {
    local before=$wrong
    that "$@"
    [ "$wrong" = "$before" ] || finish
}
same() {
    [ "$2" = "$3" ] && echo "ok     $1" || complain "$1" "it is '$2' in place of '$3'"
}
part() { printf '\n== %s (%s s)\n' "$1" "$SECONDS"; }
isnt() { ! "$@"; }
gone() { [ ! -e "$1" ] && [ ! -L "$1" ]; }

says() { # <code> <words for meshnet>
    local code=$1 is=0
    shift
    meshnet "$@" || is=$?
    [ "$is" = "$code" ] || { echo "code $is"; return 1; }
}
state() { meshnet spaces --json | jq -r "$1"; }
phase() { local is; is=$(state .phase); echo "$is"; [ "$is" = "$1" ]; }
in_place() { meshnet status --json | tee /dev/stderr | jq -e --arg a "$1" '.device.address == $a' >/dev/null; }
ask() { # <method> <page> [body]
    curl -sS --max-time 60 --fail-with-body -X "$1" ${3:+-d "$3"} "http://127.0.0.1:19072$2"
}
device() { ask GET "/$1/devices" | jq -c --arg n "$2" '.devices[] | select(.name == $n) | {id, address, fingerprint, path_id, tunnel_key, state}'; }
visit() { # <ping> <words>
    local found
    found=$(ask POST /visit/desk/18080) || { echo "$found"; return 1; }
    echo "$found"
    [ "$(printf %s "$found" | jq -r '"\(.session) \(.ping) \(.words)"')" = "true $1 $2" ] &&
        { [ -n "$2" ] || [ "$(printf %s "$found" | jq -r .tcp)" = silence ]; }
}

# A server with two spaces, a relay and a laptop in each space.
start_server() {
    node "$here/server.mjs" "$programs" "$(mktemp -d)/around" "$logs" >"$logs/around.txt" 2>&1 &
    server=$!
    must 'a server, a relay and other devices run' 60 grep -q ready "$logs/around.txt"
    home=$(ask GET /spaces | jq -r .home) lab=$(ask GET /spaces | jq -r .lab)
    laptop_home=$(device home laptop | jq -r .address) laptop_lab=$(device lab laptop | jq -r .address)
}
# It listens on every address, and says hello to everybody.
start_listener() {
    python3 -c '
import socket
s = socket.create_server(("0.0.0.0", 18080))
while True:
    c = s.accept()[0]
    try: c.sendall(b"hello from desk")
    except OSError: pass
    c.close()' &
    listener=$!
}
finish() {
    printf '\n%s wrong, after %s s\n' "$wrong" "$SECONDS"
    [ "$wrong" = 0 ] || exit 1
    echo 'everything went as expected'
}
