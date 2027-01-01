#!/bin/sh
# Installs MeshNet as a service that starts with this computer, on every Linux with systemd,
# OpenRC (Alpine) or procd (OpenWrt).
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

# Who starts the services of this computer. It is asked, not guessed from the distribution's name.
if [ -d /run/systemd/system ]; then
    manager=systemd
elif [ -d /run/openrc ]; then
    manager=openrc
elif [ -x /sbin/procd ]; then
    manager=procd
else
    manager=
fi

bin=/usr/local/bin
state=/var/lib/meshnet-agent
service=meshnet-agent
unit=/etc/init.d/$service
log=/var/log/meshnet-agent.log
card_driver=/dev/net/tun
firewall=/etc/config/firewall
# How long the service may take to answer, or to end, where nobody tells us.
patience=20
case $manager in
systemd)
    service=meshnet-agent.service
    unit=/etc/systemd/system/$service
    ;;
procd)
    # Nobody looks into /usr/local there, and /var is empty after each start.
    bin=/usr/bin
    state=/etc/meshnet-agent
    ;;
esac
# Of an installation from before the service had a list of spaces.
settings=/etc/meshnet-agent.env
# What an installation replaces, and where it keeps it until the new version has answered.
files="$bin/meshnet $bin/meshnet-agent $unit"
before=$bin/.meshnet-before

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

# The terminal may be gone by now. That must not keep us from going back.
say() {
    echo "$1" >&2 || true
}

usage() {
    fail "usage: sudo ./install.sh [<key>] [<name>]   or   sudo ./install.sh --uninstall [--forget]"
}

unit_text() {
    "text_for_$manager"
}

text_for_openrc() {
    cat <<END
#!/sbin/openrc-run
description="MeshNet"
supervisor=supervise-daemon
command=$bin/meshnet-agent
command_args="service $state --log $log"
respawn_delay=5
# It is started again for as long as it takes.
respawn_max=0
retry="TERM/10/KILL/5"

depend() {
    after net firewall
}

start_pre() {
    # Nobody else loads it after a start of the computer.
    [ -e $card_driver ] || modprobe -q tun
    checkpath -d -m 0755 /run/meshnet
}
END
}

text_for_procd() {
    cat <<END
#!/bin/sh /etc/rc.common
USE_PROCD=1
START=95
STOP=10

start_service() {
    procd_open_instance
    procd_set_param command $bin/meshnet-agent service $state
    # After 5 seconds, and for as long as it takes.
    procd_set_param respawn 3600 5 0
    procd_set_param term_timeout 10
    procd_set_param stdout 1
    procd_set_param stderr 1
    procd_close_instance
}
END
}

text_for_systemd() {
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

# What the service managers have in common: start, stop, enable, disable.
manage() {
    case $manager:$1 in
    systemd:*able) systemctl "$1" --quiet "$service" ;;
    # `start` returns when the service says that it runs.
    systemd:*) systemctl "$1" "$service" ;;
    openrc:enable) rc-update -q add "$service" default ;;
    # It complains if somebody has done that already.
    openrc:disable) rc-update -q -a del "$service" || true ;;
    openrc:*) rc-service -q "$service" "$1" ;;
    procd:*) "$unit" "$1" ;;
    esac
}

units_changed() {
    [ "$manager" != systemd ] || systemctl daemon-reload
}

# Only systemd waits for a service. The others say "started" and "stopped" too early.
within_patience() {
    [ "$manager" != systemd ] || patience=0
    waited=0
    while ! "$@" 2>/dev/null; do
        [ "$waited" -lt "$patience" ] || return 1
        sleep 1
        waited=$((waited + 1))
    done
}

silent() {
    ! answers
}

stop_service() {
    manage stop && within_patience silent
}

start_service() {
    unit_text >"$unit" &&
        { [ "$manager" = systemd ] || chmod 755 "$unit"; } &&
        units_changed &&
        manage enable &&
        manage start &&
        within_patience answers
}

last_words() {
    case $manager in
    systemd) journalctl -q -o cat -n 5 -u "$service" ;;
    openrc) tail -n 5 "$log" ;;
    procd) logread -e "$service" | tail -n 5 ;;
    esac
}

# The service makes its network card with this. OpenWrt has it as a package for its own kernel.
need_card_driver() {
    [ -e "$card_driver" ] || modprobe tun 2>/dev/null || true
    if [ ! -e "$card_driver" ] && [ "$manager" = procd ]; then
        echo "MeshNet needs the package kmod-tun of OpenWrt. It is installed now."
        if command -v apk >/dev/null; then
            apk add --update-cache kmod-tun
        else
            opkg update && opkg install kmod-tun
        fi || fail "kmod-tun cannot be installed. MeshNet needs it"
        modprobe tun 2>/dev/null || true
    fi
    [ -e "$card_driver" ] || fail "this kernel has no $card_driver, and MeshNet needs it"
}

# OpenWrt refuses what comes from a card that it does not know. What gets in by this one was
# allowed by the rules of the space already, as with the firewall of Windows.
open_firewall() {
    [ "$manager" = procd ] && [ -e "$firewall" ] || return 0
    uci -q batch <<END || true
set firewall.meshnet=zone
set firewall.meshnet.name=meshnet
set firewall.meshnet.device=meshnet0
set firewall.meshnet.input=ACCEPT
set firewall.meshnet.output=ACCEPT
set firewall.meshnet.forward=REJECT
commit firewall
END
    # `batch` does not say whether it worked.
    [ "$(uci -q get firewall.meshnet.input)" = ACCEPT ] ||
        say "warning: the firewall of OpenWrt could not be changed, so other devices cannot reach this one"
    /etc/init.d/firewall reload >/dev/null 2>&1 || true
}

close_firewall() {
    [ "$manager" = procd ] && uci -q get firewall.meshnet >/dev/null || return 0
    uci -q delete firewall.meshnet
    uci -q commit firewall
    /etc/init.d/firewall reload >/dev/null 2>&1 || true
}

# Whatever it answers: 4 is "not connected", such as without a space.
answers() {
    "$bin/meshnet" status >/dev/null || [ "$?" = 4 ]
}

# Where a file waits in the way back. Only with systemd do unit and program differ in name.
kept_of() {
    case $1 in
    "$unit") echo "$before/meshnet-agent.service" ;;
    *) echo "$before/${1##*/}" ;;
    esac
}

# From here on there is a way back: programs and unit as they were, or nothing if there was
# nothing. It appears as a whole, and stays until the new version has answered. So whoever finds
# it knows that an installation was cut off.
keep_old() {
    mkdir -m 700 "$before.part"
    for file in $files; do
        kept=$(kept_of "$file")
        [ ! -e "$file" ] || cp -p "$file" "$before.part/${kept##*/}"
    done
    mv "$before.part" "$before"
}

forget_old() {
    mv "$before" "$before.part"
    rm -rf "${before:?}.part"
}

# Can be cut off as well, and then begins again: nothing is taken out of the way back.
restore() {
    stop_service 2>/dev/null || true
    [ ! -e "$before/adopted" ] || rm -f "$state/spaces.json"
    [ -e "$(kept_of "$unit")" ] || manage disable 2>/dev/null || true
    for file in $files; do
        if [ -e "$(kept_of "$file")" ]; then
            cp -p "$(kept_of "$file")" "$(new_of "$file")"
            mv -f "$(new_of "$file")" "$file"
        else
            rm -f "$file"
        fi
    done
    units_changed
    [ ! -e "$unit" ] || manage start || true
    forget_old
}

go_back() {
    trap '' INT TERM HUP
    restore
    [ ! -e "$unit" ] || within_patience answers ||
        fail "the new version was not installed. The old one is back, but does not answer yet"
    [ ! -e "$unit" ] || fail "the new version was not installed, and the old one runs again"
    fail "MeshNet was not installed"
}

does_not_end() {
    trap '' INT TERM HUP PIPE
    say "The old version does not end."
    go_back
}

does_not_start() {
    trap '' INT TERM HUP PIPE
    say "It does not start. What it said last:"
    last_words >&2 || true
    go_back
}

interrupted() {
    trap '' INT TERM HUP PIPE
    say "Interrupted."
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
        open_firewall
        forget_old
    elif [ -d "$before" ]; then
        say "The last installation was cut off. First everything goes back as it was."
        restore
    fi
    # Its last step may be missing.
    ! grep -qs 'meshnet-agent service' "$unit" || rm -f "$settings"
}

install_service() {
    mkdir -p "$bin"
    # Whoever can write there could replace a program that runs as root.
    # Read from `ls`, because the `find` of small systems cannot ask for the owner.
    ls -ldnL "${bin%/*}" "$bin" | while read -r mode _ user group _; do
        case $mode:$user:$group in
        ????????w*) exit 1 ;;
        ?????w*:0:0 | ?????[!w]*:0:*) ;;
        *) exit 1 ;;
        esac
    done ||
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
        # Not with `install`, which OpenWrt does not have.
        cp "$here/$program" "$(new_of "$bin/$program")"
        chown 0:0 "$(new_of "$bin/$program")"
        chmod 755 "$(new_of "$bin/$program")"
    done
    # Without arguments the agent only explains itself, and ends with 2. So does a shell that takes
    # the program of another CPU for a script, but with other words.
    code=0
    said=$("$(new_of "$bin/meshnet-agent")" 2>&1) || code=$?
    case $code:$said in
    2:*'meshnet-agent service'*) ;;
    *) fail "this package does not work on this computer ($(uname -m)): $said" ;;
    esac
    need_card_driver

    keep_old
    [ ! -e "$unit" ] || stop_service || does_not_end
    for program in meshnet meshnet-agent; do
        mv -f "$(new_of "$bin/$program")" "$bin/$program"
    done
    adopt_old_place && start_service || does_not_start
    # It works. Going back now would be the surprise.
    trap '' INT TERM HUP
    open_firewall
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
        stop_service || fail "MeshNet does not end. Nothing was removed"
        manage disable
        rm -f "$unit" "$settings" "$bin/meshnet" "$bin/meshnet-agent"
        units_changed
        close_firewall
        echo "MeshNet is removed."
    elif [ -z "$1" ] || [ ! -d "$state" ]; then
        fail "MeshNet is not installed"
    fi
    if [ -n "$1" ]; then
        rm -rf "${state:?}"
        rm -f "$log" "${log%.log}.old.log"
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
    [ -n "$manager" ] ||
        fail "neither systemd, OpenRC nor procd runs here, and one of them has to start MeshNet"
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
