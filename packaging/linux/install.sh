#!/bin/sh
# Installs MeshNet as a service that starts with this computer.
#   sudo ./install.sh [<key>] [<name>]     with a key, this computer also joins that space
#   sudo ./install.sh --uninstall          the keys and the spaces of this computer stay
#   sudo ./install.sh --uninstall --forget they go too, and it is a new device afterwards
# Run again with a newer package, it replaces the programs and keeps everything else.
set -eu
umask 022
PATH=/usr/sbin:/usr/bin:/sbin:/bin
LC_ALL=C
export PATH LC_ALL

bin=/usr/local/bin
state=/var/lib/meshnet-agent
service=meshnet-agent.service
unit=/etc/systemd/system/$service
# Of an installation from before the service had a list of spaces.
settings=/etc/meshnet-agent.env

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

usage() {
    fail "usage: sudo ./install.sh [<key>] [<name>]   or   sudo ./install.sh --uninstall [--forget]"
}

unit_text() {
    cat <<END
[Unit]
Description=MeshNet
After=network.target
# It asks again by itself for as long as it takes. So systemd should not give up either.
StartLimitIntervalSec=0

[Service]
# It has started when \`meshnet\` gets answers.
Type=notify
NotifyAccess=main
UMask=0077
StateDirectory=meshnet-agent
StateDirectoryMode=0700
# There everybody may ask how it is, and root may tell it what to do.
RuntimeDirectory=meshnet
RuntimeDirectoryMode=0755
ExecStart=$bin/meshnet-agent service $state
Restart=always
RestartSec=5s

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
END
}

# What the old installer wrote, such as MESHNET_JOIN="https://...".
setting() {
    sed -n "s/^$1=\"\(.*\)\"\$/\1/p" "$settings"
}

# Whoever has the old version keeps their place in the network.
adopt_old_place() {
    [ -f "$settings" ] && [ ! -e "$state/spaces.json" ] || return 0
    "$bin/meshnet-agent" adopt "$state" "$(setting MESHNET_JOIN)" "$(setting MESHNET_NAME)" || return 1
    adopted=yes
}

start_service() {
    unit_text >"$unit" &&
        systemctl daemon-reload &&
        systemctl enable --quiet "$service" &&
        # Returns when the service says that it runs.
        systemctl start "$service" &&
        "$bin/meshnet" spaces >/dev/null
}

# From here on there is a way back: programs and unit as they were.
keep_old() {
    for file in "$bin/meshnet" "$bin/meshnet-agent" "$unit"; do
        [ ! -e "$file" ] || cp -p "$file" "$file.old"
    done
}

go_back() {
    echo "It does not start. What it said last:" >&2
    journalctl -q -o cat -n 5 -u "$service" >&2 || true
    systemctl stop "$service" || true
    [ -z "$adopted" ] || rm -f "$state/spaces.json"
    for file in "$bin/meshnet" "$bin/meshnet-agent" "$unit"; do
        [ ! -e "$file.old" ] || mv -f "$file.old" "$file"
    done
    systemctl daemon-reload
    if [ -n "$was_there" ]; then
        systemctl start "$service" || true
        fail "the new version was not installed, and the old one runs again"
    fi
    systemctl disable --quiet "$service" || true
    rm -f "$unit" "$bin/meshnet" "$bin/meshnet-agent"
    systemctl daemon-reload
    fail "MeshNet was not installed"
}

install_service() {
    # Whoever can write there could replace a program that runs as root.
    [ -z "$(find -H "${bin%/*}" "$bin" -maxdepth 0 \
        \( ! -uid 0 -o -perm -002 -o -perm -020 ! -gid 0 \))" ] ||
        fail "other users can write to $bin or the folder above. Both must belong to root alone"
    was_there='' adopted=''
    [ ! -e "$unit" ] || was_there=yes
    for program in meshnet meshnet-agent; do
        [ -n "$was_there" ] || [ ! -e "$bin/$program" ] ||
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

    keep_old
    [ -z "$was_there" ] || systemctl stop "$service"
    for program in meshnet meshnet-agent; do
        mv -f "$bin/.$program.new" "$bin/$program"
    done
    adopt_old_place && start_service || go_back
    rm -f "$settings" "$bin/meshnet.old" "$bin/meshnet-agent.old" "$unit.old"
    echo "MeshNet is installed. It runs, and starts with this computer."
}

join_space() {
    code=0
    if [ "$#" = 2 ]; then
        "$bin/meshnet" join "$1" --name "$2" || code=$?
    else
        "$bin/meshnet" join "$1" || code=$?
    fi
    # 4: it is not connected yet, such as while the admin decides. The service goes on.
    [ "$code" = 4 ] || return "$code"
}

uninstall() {
    [ -e "$unit" ] || fail "MeshNet is not installed"
    systemctl disable --now --quiet "$service"
    rm -f "$unit" "$settings" "$bin/meshnet" "$bin/meshnet-agent"
    systemctl daemon-reload
    echo "MeshNet is removed."
    if [ -n "$1" ]; then
        rm -rf "$state"
        echo "The keys of this device and its spaces are deleted."
    elif [ -d "$state" ]; then
        echo "The keys of this device and its spaces stay in $state. With them, a new installation is the same device."
    fi
}

main() {
    case "$#:${1-}:${2-}" in
    0:* | 1:--uninstall: | 2:--uninstall:--forget | 1:[!-]* | 2:[!-]*) ;;
    *) usage ;;
    esac
    [ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo"
    [ -d /run/systemd/system ] || fail "this installer needs systemd"
    if [ "${1-}" = --uninstall ]; then
        uninstall "${2-}"
        return
    fi
    install_service
    if [ "$#" -gt 0 ]; then
        join_space "$@"
    else
        "$bin/meshnet" spaces
    fi
}

main "$@"
