# What the installer and the uninstaller share. Other scripts read this with `.`; by itself it
# only defines names.
#
# These scripts run as root. Every path that they remove is written out in full, so an empty
# variable can never turn it into another one. The test runs a copy with other paths.
# shellcheck shell=sh
set -eu
umask 022
PATH=/usr/sbin:/usr/bin:/sbin:/bin
LC_ALL=C
export PATH LC_ALL

service=system/net.meshnet.agent

# The Installer keeps what is said here in /var/log/install.log.
fail() {
    printf 'MeshNet: error: %s\n' "$1" >&2
    exit 1
}

owner() {
    stat -f %u "$1"
}

# A folder that only root can change. What somebody else has put there is not used.
own_folder() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        if [ -L "$1" ] || [ ! -d "$1" ] || [ "$(owner "$1")" != 0 ]; then
            fail "$1 is there already and is not a folder of root. Remove it first"
        fi
    fi
    mkdir -p "$1"
    chown root:wheel "$1"
    chmod "$2" "$1"
}

is_loaded() {
    launchctl print "$service" >/dev/null 2>&1
}

stop_service() {
    is_loaded || return 0
    launchctl bootout "$service" 2>/dev/null || true
    # launchctl may return before the agent has ended.
    seconds=0
    while is_loaded; do
        [ "$seconds" -lt 30 ] || return 1
        sleep 1
        seconds=$((seconds + 1))
    done
}

load_service() {
    launchctl enable "$service"
    launchctl bootstrap system /Library/LaunchDaemons/net.meshnet.agent.plist
}
