#!/bin/sh
# Removes MeshNet from this Mac.
#   sudo '/Library/Application Support/MeshNet/uninstall.sh'            its keys and spaces stay
#   sudo '/Library/Application Support/MeshNet/uninstall.sh' --forget   they go too
. "$(dirname "$0")/common.sh"

[ "$(id -u)" = 0 ] || fail "run this as root, for example with sudo"
case "$#:${1-}" in
0:) forget='' ;;
1:--forget) forget=yes ;;
*) fail "usage: sudo '$0' [--forget]" ;;
esac

stop_service || fail "the service does not stop"
pkill -f '^/Applications/MeshNet.app/Contents/MacOS/MeshNet' || true
rm -f /Library/LaunchDaemons/net.meshnet.agent.plist /Library/LaunchDaemons/net.meshnet.agent.plist.old
rm -rf /Applications/MeshNet.app
case $(readlink /usr/local/bin/meshnet 2>/dev/null || true) in
'/Library/Application Support/MeshNet/meshnet') rm -f /usr/local/bin/meshnet ;;
esac
# Only what is ours. Anything else in these folders stays, and then so does the folder.
rm -f /Library/Logs/MeshNet/agent.log /Library/Logs/MeshNet/agent.old.log
rmdir /Library/Logs/MeshNet 2>/dev/null || true
rm -f '/Library/Application Support/MeshNet/meshnet' \
    '/Library/Application Support/MeshNet/meshnet-agent' \
    '/Library/Application Support/MeshNet/meshnet.old' \
    '/Library/Application Support/MeshNet/meshnet-agent.old' \
    '/Library/Application Support/MeshNet/common.sh' \
    '/Library/Application Support/MeshNet/third-party-licenses.txt' \
    '/Library/Application Support/MeshNet/uninstall.sh'
for part in net.meshnet.pkg net.meshnet.app.pkg; do
    pkgutil --forget "$part" >/dev/null 2>&1 || true
done
if [ -n "$forget" ]; then
    rm -rf '/Library/Application Support/MeshNet/node'
    rm -f '/Library/Application Support/MeshNet/spaces.json'
    rmdir '/Library/Application Support/MeshNet' 2>/dev/null || true
    echo "MeshNet, the keys of this Mac and its spaces are removed."
else
    echo "MeshNet is removed. The keys of this Mac and its spaces stay in"
    echo "/Library/Application Support/MeshNet. With them, a new installation is the same device."
fi
