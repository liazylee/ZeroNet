#!/bin/bash
# Installs the control server and nginx as ops/runbooks/three-nodes.md says, and asks for
# everything that must and must not be reachable. As root, on Linux with nginx:
#   bash deploy/single-vps/lab/check.sh <folder with meshnet-control>
# It gets a network and copies of the system's folders of its own, so nothing on this computer
# changes and nothing stays. No service is started.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
programs=$(cd "$1" && pwd)
if [ "${MESHNET_LAB:-}" != inside ]; then
    MESHNET_LAB=inside exec unshare --net --mount --pid --fork --kill-child --mount-proc \
        bash "$0" "$programs"
fi

# From here on this folder is only ours, and so is all that is written into it.
mount -t tmpfs -o mode=755 none /run
private=/run/copies
# Everything that is written below is in one of these.
for folder in etc var opt srv usr/local; do
    mkdir -p "$private/$folder"/{upper,work}
    mount -t overlay overlay -o "lowerdir=/$folder,upperdir=$private/$folder/upper,workdir=$private/$folder/work" "/$folder"
done
ip link set lo up
# Somebody at Cloudflare, two visitors who come directly, and one of them with the new protocol.
for address in 173.245.48.5/32 198.51.100.7/32 198.51.100.8/32 2606:4700::5/128 2001:db8::7/128; do
    ip address add "$address" dev lo
done

cd "$here/../../.."
domain=mesh.example.org
useradd --system --user-group --home-dir /var/lib/meshnet --shell /usr/sbin/nologin meshnet
useradd --system --user-group --home-dir /var/lib/meshnet-relay --shell /usr/sbin/nologin meshnet-relay
install -d -o meshnet -g meshnet -m 700 /var/lib/meshnet
install -d /opt/meshnet /srv/meshnet/download
install -m 755 "$programs/meshnet-control" /opt/meshnet/
install -m 644 ops/mesh_admin.py /opt/meshnet/
install -m 755 deploy/single-vps/meshnet-admin /usr/local/sbin/
echo "an installer" > /srv/meshnet/download/MeshNet-Setup.exe
# systemd does this on a server: RuntimeDirectory= in meshnet-control.service.
install -d -o meshnet -g meshnet -m 755 /run/meshnet-pairs /run/meshnet-admin
meshnet-admin init home 10.214.87.0/24
token=/var/lib/meshnet/control/admin.token
cat >> /var/lib/meshnet/control/control.toml <<END
join = { address = "$domain:443", tls = "public-ca" }
relay_pairs = "/run/meshnet-pairs/pairs"
admin_socket = "/run/meshnet-admin/socket"
END
serve() {
    runuser -u meshnet -- sh -c 'umask 077; exec /opt/meshnet/meshnet-control run /var/lib/meshnet/control' \
        > /var/lib/meshnet/log 2>&1 &
    for _ in $(seq 100); do
        if [ -S /run/meshnet-admin/socket ] && grep -q "admin's page at" /var/lib/meshnet/log; then return; fi
        sleep 0.1
    done
    cat /var/lib/meshnet/log
    exit 1
}
serve

certificates=/etc/letsencrypt/live/$domain
install -d "$certificates"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj "/CN=$domain" \
    -addext "subjectAltName=DNS:$domain" -keyout "$certificates/privkey.pem" -out "$certificates/fullchain.pem" 2>/dev/null
install -m 644 deploy/single-vps/nginx-upstream.conf /etc/nginx/snippets/meshnet-control.conf
install -m 644 deploy/single-vps/nginx-page.conf /etc/nginx/snippets/meshnet-page.conf
install -m 644 deploy/single-vps/nginx-cloudflare.conf /etc/nginx/snippets/meshnet-cloudflare.conf
sed "s/mesh\.example\.org/$domain/g" "${MESHNET_SITE:-deploy/single-vps/nginx.conf}" > /etc/nginx/sites-available/$domain
ln -s /etc/nginx/sites-available/$domain /etc/nginx/sites-enabled/
nginx -t
nginx
python3 -I "$here/check.py" "$certificates/fullchain.pem" $token

echo "-- meshnet-admin"
expect() { # what it should say or complain, then the command
    local wanted=$1 said
    shift
    said=$("$@" 2>&1) || true
    case $said in
    *"$wanted"*) echo "ok: ${*:1:5}" ;;
    *) echo "BAD: $*: $said"; exit 1 ;;
    esac
}
expect "friends 10.99.8.0/24: admission by key, members may: ping" \
    meshnet-admin add-network friends 10.99.8.0/24 --admission key --members-may ping
expect "admission by approval, members may: ping tcp udp" \
    meshnet-admin --network friends set --admission approval --members-may everything
expect "home 10.214.87.0/24: admission by approval, members may: ping" meshnet-admin set --members-may ping
expect "needs --admission" meshnet-admin set
first=$(meshnet-admin key)
friends=$(meshnet-admin --network friends key)
case $first$friends in "$domain/"*"$domain/"*) ;; *) echo "BAD: $first $friends"; exit 1 ;; esac
expect "$domain/" meshnet-admin new-key
[ "$(meshnet-admin key)" != "$first" ] && [ "$(meshnet-admin --network friends key)" = "$friends" ]
echo "ok: only that key is another one"
expect "admission by approval" meshnet-admin networks
expect "first_network" meshnet-admin delete-network home
expect "deleted friends" meshnet-admin delete-network friends
expect "no_such_network" meshnet-admin --network friends list
expect "ID NAME STATE" meshnet-admin list
cp $token /run/old.token
runuser -u meshnet -- sh -c 'umask 077; cd /var/lib/meshnet/control &&
    /opt/meshnet/meshnet-control new-admin-token . > new.token && mv new.token admin.token' 2>/dev/null
python3 -I "$here/check.py" "$certificates/fullchain.pem" /run/old.token old-token
expect "ID NAME STATE" meshnet-admin list

echo "-- while the control server is off"
pkill -KILL -x meshnet-control
sleep 0.3
python3 -I "$here/check.py" "$certificates/fullchain.pem" $token off
for account in www-data meshnet-relay nobody; do
    if runuser -u "$account" -- python3 -I -c '
import os, socket
os.unlink("/run/meshnet-admin/socket")
socket.socket(socket.AF_UNIX).bind("/run/meshnet-admin/socket")' 2>/dev/null; then
        echo "BAD: $account can put a page of its own there"
        exit 1
    fi
done
echo "ok: no other account can answer in its place"
serve
sleep 1
python3 -I "$here/check.py" "$certificates/fullchain.pem" $token again
