#!/bin/sh
# Installs the MeshNet agent as a service that connects at every start of this computer.
#   sudo ./install.sh '<join line>' [name]
#   sudo ./install.sh --uninstall
# Run again with a newer package, it replaces the programs and keeps the keys.
set -eu
umask 022
PATH=/usr/sbin:/usr/bin:/sbin:/bin
LC_ALL=C
export PATH LC_ALL

bin=/usr/local/bin
keys=/var/lib/meshnet-agent/node
settings=/etc/meshnet-agent.env
service=meshnet-agent.service
unit=/etc/systemd/system/$service

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

usage() {
    fail "usage: sudo ./install.sh '<join line>' [name]   or   sudo ./install.sh --uninstall"
}

# The line and the name go into a file that systemd reads, so nothing else may be in them.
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

# "Office_PC.example.org" becomes "office-pc".
name_from() {
    printf '%s' "${1%%.*}" | tr 'A-Z' 'a-z' | tr -cs 'a-z0-9-' '-' | cut -c 1-63 |
        sed 's/^-*//; s/-*$//'
}

settings_text() {
    cat <<EOF
# Written by install.sh of MeshNet, read by $service.
MESHNET_JOIN="$1"
MESHNET_NAME="$2"
EOF
}

unit_text() {
    cat <<EOF
[Unit]
Description=MeshNet device agent
After=network-online.target
Wants=network-online.target
# A device that was removed may be approved again later, so it never stops asking.
StartLimitIntervalSec=0

[Service]
UMask=0077
StateDirectory=meshnet-agent
StateDirectoryMode=0700
# The agent answers \`meshnet status\` there, and everybody may ask.
RuntimeDirectory=meshnet
RuntimeDirectoryMode=0755
EnvironmentFile=$settings
ExecStart=$bin/meshnet-agent connect $keys \${MESHNET_JOIN} \${MESHNET_NAME}
Restart=always
RestartSec=15s

# It is root only to make its network card.
CapabilityBoundingSet=CAP_NET_ADMIN
DevicePolicy=closed
DeviceAllow=/dev/net/tun rw
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictNamespaces=true
LockPersonality=true
MemoryDenyWriteExecute=true
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
EOF
}

# What the agent has said since its last start.
agent_log() {
    run=$(systemctl show -p InvocationID --value "$service")
    journalctl -q -o cat "_SYSTEMD_INVOCATION_ID=$run"
}

# The agent shows its fingerprint when the control server has answered.
report() {
    seconds=0 fingerprint='' said=''
    while [ "$seconds" -lt 40 ]; do
        said=$(agent_log || true)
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
        echo "More of them: sudo journalctl -u $service"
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
    name=${2-$(name_from "$(uname -n)")}
    is_name "$name" ||
        fail "a name has 1 to 63 of a-z, 0-9 and -, and no - at the ends. Give one after the join line"
    # Whoever can write there could replace a program that runs as root.
    [ -z "$(find -H "${bin%/*}" "$bin" -maxdepth 0 \
        \( ! -uid 0 -o -perm -002 -o -perm -020 ! -gid 0 \))" ] ||
        fail "other users can write to $bin or the folder above. Both must belong to root alone"
    for program in meshnet meshnet-agent; do
        [ -e "$unit" ] || [ ! -e "$bin/$program" ] ||
            fail "$bin/$program is there already, and not from this installer. Remove it first"
    done

    here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
    trap 'rm -f "$bin/.meshnet.new" "$bin/.meshnet-agent.new"' EXIT
    for program in meshnet meshnet-agent; do
        [ -f "$here/$program" ] || fail "$here/$program is missing"
        install -o root -g root -m 755 "$here/$program" "$bin/.$program.new"
    done
    # Without arguments the agent only explains itself, and ends with 2.
    code=0
    said=$("$bin/.meshnet-agent.new" 2>&1) || code=$?
    [ "$code" = 2 ] || fail "this package does not work on this computer: $said"

    if [ -e "$unit" ]; then systemctl stop "$service"; fi
    [ ! -e /sys/class/net/meshnet0 ] ||
        fail "another agent has the network card meshnet0. Stop it and run this again"
    for program in meshnet meshnet-agent; do
        mv -f "$bin/.$program.new" "$bin/$program"
    done
    settings_text "$line" "$name" >"$settings"
    unit_text >"$unit"
    systemctl daemon-reload
    systemctl enable --quiet "$service"
    systemctl start "$service"
    echo "The MeshNet agent is installed, with the name $name. It starts with this computer."
    report
}

uninstall() {
    [ -e "$unit" ] || fail "the MeshNet agent is not installed"
    systemctl disable --now --quiet "$service"
    rm -f "$unit" "$settings" "$bin/meshnet" "$bin/meshnet-agent"
    systemctl daemon-reload
    echo "The MeshNet agent is removed."
    [ ! -d "$keys" ] || echo "The keys of this device stay in $keys. With them, a new installation is the same device."
}

main() {
    [ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo"
    [ -d /run/systemd/system ] || fail "this installer needs systemd"
    case "$#:${1-}" in
    1:--uninstall) uninstall ;;
    [12]:[!-]*) install_agent "$@" ;;
    *) usage ;;
    esac
}

main "$@"
