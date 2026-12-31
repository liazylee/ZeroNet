#!/bin/sh
# Installs the MeshNet agent as a service that connects at every start of this Mac.
#   sudo ./install.sh '<join line>' [name]
#   sudo ./install.sh --uninstall
# Run again with a newer package, it replaces the programs and keeps the keys.
set -eu
umask 022
PATH=/usr/sbin:/usr/bin:/sbin:/bin
LC_ALL=C
export PATH LC_ALL

app='/Library/Application Support/MeshNet'
keys=$app/node
logs=/Library/Logs/MeshNet
log=$logs/agent.log
label=net.meshnet.agent
plist=/Library/LaunchDaemons/$label.plist
link=/usr/local/bin/meshnet

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

usage() {
    fail "usage: sudo ./install.sh '<join line>' [name]   or   sudo ./install.sh --uninstall"
}

# The line and the name go into a file that launchd reads, so nothing else may be in them.
is_join_line() {
    case $1 in *[!]A-Za-z0-9.:/#,_[-]*) return 1 ;; esac
    hex='[0-9a-fA-F]{64}'
    host='([A-Za-z0-9._-]+|\[[0-9a-fA-F:.]+\])'
    printf '%s\n' "$1" |
        grep -Eq "^https://$host:[1-9][0-9]{0,4}#$hex,(public-ca|sha256:$hex(,sha256:$hex)*)\$"
}

is_name() {
    case $1 in '' | -* | *- | *[!a-z0-9-]*) return 1 ;; esac
    [ "${#1}" -le 63 ]
}

# "Office_Mac.local" becomes "office-mac".
name_from() {
    printf '%s' "${1%%.*}" | tr 'A-Z' 'a-z' | tr -cs 'a-z0-9-' '-' | cut -c 1-63 |
        sed 's/^-*//; s/-*$//'
}

plist_text() {
    cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>$label</string>
    <key>ProgramArguments</key>
    <array>
        <string>$app/meshnet-agent</string>
        <string>connect</string>
        <string>$keys</string>
        <string>$1</string>
        <string>$2</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>30</integer>
    <key>StandardOutPath</key>
    <string>$log</string>
    <key>StandardErrorPath</key>
    <string>$log</string>
</dict>
</plist>
EOF
}

# A folder that only root can change. What somebody else has put there is not used.
own_folder() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        if [ -L "$1" ] || [ ! -d "$1" ] || [ "$(stat -f %u "$1")" != 0 ]; then
            fail "$1 is there already and is not a folder of root. Remove it first"
        fi
    fi
    mkdir -p "$1"
    chown root:wheel "$1"
    chmod "$2" "$1"
}

is_loaded() {
    launchctl print "system/$label" >/dev/null 2>&1
}

stop_agent() {
    is_loaded || return 0
    launchctl bootout "system/$label" 2>/dev/null || true
    # launchctl may return before the agent has ended.
    seconds=0
    while is_loaded; do
        [ "$seconds" -lt 30 ] || fail "the agent does not stop"
        sleep 1
        seconds=$((seconds + 1))
    done
}

# The agent shows its fingerprint when the control server has answered.
report() {
    seconds=0 fingerprint='' said=''
    while [ "$seconds" -lt 40 ]; do
        said=$(cat "$log" 2>/dev/null || true)
        fingerprint=$(printf '%s\n' "$said" |
            sed -n 's/^device fingerprint: \([0-9a-f-]*\)$/\1/p' | tail -n 1)
        [ -z "$fingerprint" ] || break
        ! printf '%s\n' "$said" | grep -q '^error: ' || break
        sleep 1
        seconds=$((seconds + 1))
    done
    if [ -z "$fingerprint" ]; then
        echo "The agent is installed, but it cannot join yet. It keeps trying. Its last words:"
        printf '%s\n' "$said" | tail -n 5
        echo "More of them: $log"
        return 1
    fi
    echo
    echo "Device fingerprint: $fingerprint"
    case $said in
    *' is approved'*) echo "This device is approved." ;;
    *)
        echo "Give it to the admin, who compares it and approves this device."
        echo "Then the agent connects by itself."
        ;;
    esac
    echo "Once it is connected, this shows the state: meshnet status"
}

install_agent() {
    line=$1
    is_join_line "$line" || fail "this is not a complete join line. It looks like
  https://mesh.example.org:443#<64 digits>,public-ca
and needs single quotes around it"
    name=${2-$(name_from "$(scutil --get LocalHostName 2>/dev/null || uname -n)")}
    is_name "$name" ||
        fail "a name has 1 to 63 of a-z, 0-9 and -, and no - at the ends. Give one after the join line"

    here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
    for program in meshnet meshnet-agent; do
        [ -f "$here/$program" ] || fail "$here/$program is missing"
    done
    own_folder "$app" 755
    own_folder "$keys" 700
    own_folder "$logs" 755
    trap 'rm -f "$app/.meshnet.new" "$app/.meshnet-agent.new"' EXIT
    # Always new files: macOS kills a signed program whose file was overwritten.
    for program in meshnet meshnet-agent; do
        rm -f "$app/.$program.new"
        install -o root -g wheel -m 755 "$here/$program" "$app/.$program.new"
    done
    # Without arguments the agent only explains itself, and ends with 2.
    code=0
    said=$("$app/.meshnet-agent.new" 2>&1) || code=$?
    [ "$code" = 2 ] || fail "this package does not work on this Mac: $said
If a browser downloaded it, macOS blocks it until you run this in its folder:
  xattr -d com.apple.quarantine meshnet meshnet-agent"

    stop_agent
    ! ifconfig utun90 >/dev/null 2>&1 ||
        fail "another agent or VPN has the network card utun90. Stop it and run this again"
    for program in meshnet meshnet-agent; do
        mv -f "$app/.$program.new" "$app/$program"
    done
    mkdir -p "${link%/*}"
    if [ -L "$link" ] || [ ! -e "$link" ]; then
        ln -sfn "$app/meshnet" "$link"
    else
        echo "note: $link is another program and stays. Use \"$app/meshnet\" instead"
    fi
    plist_text "$line" "$name" >"$plist"
    chown root:wheel "$plist"
    chmod 644 "$plist"
    # So that the log begins with this start.
    [ ! -f "$log" ] || mv -f "$log" "$logs/agent.old.log"
    launchctl enable "system/$label"
    launchctl bootstrap system "$plist"
    echo "The MeshNet agent is installed, with the name $name. It starts with this Mac."
    report
}

uninstall() {
    stop_agent
    rm -f "$plist" "$app/meshnet" "$app/meshnet-agent" "$log" "$logs/agent.old.log"
    [ "$(readlink "$link" 2>/dev/null)" != "$app/meshnet" ] || rm -f "$link"
    [ ! -d "$logs" ] || rmdir "$logs" 2>/dev/null || true
    echo "The MeshNet agent is removed."
    [ ! -d "$keys" ] || echo "The keys of this device stay in $keys. With them, a new installation is the same device."
}

main() {
    [ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo"
    [ "$(uname -s)" = Darwin ] || fail "this installer is for macOS"
    case "$#:${1-}" in
    1:--uninstall) uninstall ;;
    [12]:[!-]*) install_agent "$@" ;;
    *) usage ;;
    esac
}

main "$@"
