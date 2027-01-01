#!/bin/sh
# Installs MeshNet as a service that starts with this computer.
#   sudo ./install.sh [<key>] [<name>]     with a key, this computer also joins that space
#   sudo ./install.sh --uninstall          the keys and the spaces of this computer stay
#   sudo ./install.sh --uninstall --forget they go too, and it is a new device afterwards
# Run again with a newer package, it replaces the programs and keeps everything else. If it is
# cut off, what was there before runs again: at once after Ctrl-C, and after a power cut as soon
# as this runs again.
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
# What an installation replaces, and where it keeps it until the new version has answered.
files="$bin/meshnet $bin/meshnet-agent $unit"
before=$bin/.meshnet-before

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
    # First, so that whoever goes back knows that this file is ours.
    : >"$before/adopted" &&
        "$bin/meshnet-agent" adopt "$state" "$(setting MESHNET_JOIN)" "$(setting MESHNET_NAME)"
}

start_service() {
    unit_text >"$unit" &&
        systemctl daemon-reload &&
        systemctl enable --quiet "$service" &&
        # Returns when the service says that it runs.
        systemctl start "$service" &&
        answers
}

# Whatever it answers: 4 is "not connected", such as without a space.
answers() {
    "$bin/meshnet" status >/dev/null || [ "$?" = 4 ]
}

# From here on there is a way back: programs and unit as they were, or nothing if there was
# nothing. It appears as a whole, and stays until the new version has answered. So whoever finds
# it knows that an installation was cut off.
keep_old() {
    mkdir -m 700 "$before.part"
    for file in $files; do
        [ ! -e "$file" ] || cp -p "$file" "$before.part"
    done
    mv "$before.part" "$before"
}

forget_old() {
    mv "$before" "$before.part"
    rm -rf "${before:?}.part"
}

# Can be cut off as well, and then begins again: nothing is taken out of the way back.
restore() {
    systemctl stop "$service" 2>/dev/null || true
    [ ! -e "$before/adopted" ] || rm -f "$state/spaces.json"
    [ -e "$before/$service" ] || systemctl disable --quiet "$service" 2>/dev/null || true
    for file in $files; do
        if [ -e "$before/${file##*/}" ]; then
            cp -p "$before/${file##*/}" "$(new_of "$file")"
            mv -f "$(new_of "$file")" "$file"
        else
            rm -f "$file"
        fi
    done
    systemctl daemon-reload
    [ ! -e "$unit" ] || systemctl start "$service" || true
    forget_old
}

go_back() {
    trap '' INT TERM HUP
    restore
    [ ! -e "$unit" ] || fail "the new version was not installed, and the old one runs again"
    fail "MeshNet was not installed"
}

does_not_start() {
    echo "It does not start. What it said last:" >&2
    journalctl -q -o cat -n 5 -u "$service" >&2 || true
    go_back
}

interrupted() {
    trap '' INT TERM HUP
    echo "Interrupted." >&2
    [ ! -d "$before" ] || go_back
    exit 130
}

# Beside the file, so that it takes its place in one step.
new_of() {
    printf '%s/.%s.new' "${1%/*}" "${1##*/}"
}

clean_up() {
    for file in $files; do rm -f "$(new_of "$file")"; done
    rm -rf "${before:?}.part"
}

after_an_interruption() {
    clean_up
    # Only the last steps are missing if the new version answers. By now somebody may have joined
    # other spaces with it.
    if [ -d "$before" ] && answers 2>/dev/null; then
        forget_old
    elif [ -d "$before" ]; then
        echo "The last installation was cut off. First everything goes back as it was."
        restore
    fi
    # Its last step may be missing.
    ! grep -qs 'meshnet-agent service' "$unit" || rm -f "$settings"
}

install_service() {
    # Whoever can write there could replace a program that runs as root.
    [ -z "$(find -H "${bin%/*}" "$bin" -maxdepth 0 \
        \( ! -uid 0 -o -perm -002 -o -perm -020 ! -gid 0 \))" ] ||
        fail "other users can write to $bin or the folder above. Both must belong to root alone"
    after_an_interruption
    for program in meshnet meshnet-agent; do
        [ -e "$unit" ] || [ ! -e "$bin/$program" ] ||
            fail "$bin/$program is there already, and not from this installer. Remove it first"
    done

    here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
    trap clean_up EXIT
    trap interrupted INT TERM HUP
    for program in meshnet meshnet-agent; do
        [ -f "$here/$program" ] || fail "$here/$program is missing"
        install -o root -g root -m 755 "$here/$program" "$(new_of "$bin/$program")"
    done
    # Without arguments the agent only explains itself, and ends with 2.
    code=0
    said=$("$(new_of "$bin/meshnet-agent")" 2>&1) || code=$?
    [ "$code" = 2 ] || fail "this package does not work on this computer: $said"

    keep_old
    [ ! -e "$unit" ] || systemctl stop "$service"
    for program in meshnet meshnet-agent; do
        mv -f "$(new_of "$bin/$program")" "$bin/$program"
    done
    adopt_old_place && start_service || does_not_start
    # It works. Going back now would be the surprise.
    trap '' INT TERM HUP
    forget_old
    rm -f "$settings"
    trap - INT TERM HUP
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
    after_an_interruption
    if [ -e "$unit" ]; then
        systemctl disable --now --quiet "$service"
        rm -f "$unit" "$settings" "$bin/meshnet" "$bin/meshnet-agent"
        systemctl daemon-reload
        echo "MeshNet is removed."
    elif [ -z "$1" ] || [ ! -d "$state" ]; then
        fail "MeshNet is not installed"
    fi
    if [ -n "$1" ]; then
        rm -rf "${state:?}"
        echo "The keys of this device and its spaces are deleted."
    elif [ -d "$state" ]; then
        echo "The keys of this device and its spaces stay in $state. With them, a new installation is the same device."
        echo "To delete them too: sudo $0 --uninstall --forget"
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
