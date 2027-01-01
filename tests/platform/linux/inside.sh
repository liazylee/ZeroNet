#!/bin/bash
# The part of run.sh inside the container: a server with a relay, another device, and the machines.
#   inside.sh <x64|arm64> <system>...
#   inside.sh --one <system> <number>      one machine, called by the line above
set -u
here=/lab
net=10.50.0
work=/work
space() { curl -sSk --fail-with-body -H "authorization: Bearer $(cat $work/token)" "https://$net.1:19070/v1/admin/networks$1" "${@:2}"; }
peer() { ip netns exec peer "$@"; }
address_of() { space /lab/devices | jq -r --arg n "$1" '.devices[] | select(.name == $n and .state == "approved") | .address'; }
# within <seconds> <command>
within() {
    local end=$((SECONDS + $1))
    shift
    until "$@"; do
        [ "$SECONDS" -lt "$end" ] || return 1
        # Some refuse whoever knocks too often, such as the SSH of new systems.
        sleep 3
    done
}

surroundings() {
    mkdir -p $work
    ip link add br0 type bridge
    ip addr add $net.1/24 dev br0
    ip link set br0 up
    sysctl -qw net.ipv4.ip_forward=1
    nft "add table ip lab; add chain ip lab out { type nat hook postrouting priority 100; }; add rule ip lab out ip saddr $net.0/24 oifname != br0 masquerade"
    # The machines get their packages from the internet, and nothing else.
    dnsmasq --interface=br0 --bind-interfaces --dhcp-range=$net.100,$net.200,12h \
        $(for n in $(seq 100 140); do echo "--dhcp-host=52:54:00:00:00:$(printf %02x "$n"),$net.$n"; done)
    ssh-keygen -q -t ed25519 -N '' -f $work/key

    /servers/meshnet-control init $work/control home 10.77.0.0/24 >$work/token
    relay="{ address = \"$net.1:19080\", name = \"r\", $(/servers/meshnet-relay new-certificate $work/relay) }"
    cat >$work/control/control.toml <<END
listen = "$net.1:19070"
lease_minutes = 60
relay_pairs = "$work/pairs"
stun_server = "$net.1:19478"
relay = $relay
END
    /servers/meshnet-control run $work/control >"/logs/control-$cpu.log" 2>&1 &
    /servers/meshnet-relay --tls $work/relay --listen $net.1:19080 --stun $net.1:19478 --name r \
        --allow-from $work/pairs >"/logs/relay-$cpu.log" 2>&1 &
    within 20 space '' >/dev/null 2>&1 || { echo 'the server does not answer'; exit 1; }
    space '' -X POST -d '{"name":"lab","prefix":"10.78.0.0/24","admission":"key","members_may":["ping"]}' >/dev/null
    space /lab/key | jq -r .key >$work/space

    # The other device has a network, a card and an address of its own.
    ip netns add peer
    ip link add to-peer master br0 up type veth peer name eth0 netns peer
    peer ip addr add $net.2/24 dev eth0
    peer ip link set eth0 up
    peer ip link set lo up
    peer ip route add default via $net.1
    mkdir $work/peer
    tar -C $work/peer -xzf /packages/meshnet-linux-x64.tar.gz
    peer $work/peer/meshnet/meshnet-agent service $work/peer/state >"/logs/peer-$cpu.log" 2>&1 &
    within 10 test -S /run/meshnet/control.sock
    $work/peer/meshnet/meshnet join "$(cat $work/space)" --name peer >/dev/null
    within 20 peer ping -c 1 -W 1 "$(address_of peer)" >/dev/null || { echo 'the other device is not connected'; exit 1; }
}

prepare_cloud() {
    qemu-img create -q -f qcow2 -F qcow2 -b "/images/$name" disk.qcow2 10G
    printf 'instance-id: %s\nlocal-hostname: %s\n' "$device" "$device" >meta-data
    # A script, because the small one of Alpine understands that as well.
    cat >user-data <<END
#!/bin/sh
mkdir -p /root/.ssh && chmod 700 /root/.ssh
echo '$(cat $work/key.pub)' >/root/.ssh/authorized_keys
chmod 600 /root/.ssh/authorized_keys
sed -i 's/^root:![^:]*:/root:*:/' /etc/shadow
! command -v restorecon || restorecon -R /root/.ssh /etc/shadow
END
    genisoimage -quiet -V cidata -J -r -o seed.iso user-data meta-data
    machine+=(-drive file=disk.qcow2,if=virtio -drive file=seed.iso,if=virtio,format=raw,readonly=on)
    memory=768
    # Its kernel does not even start with that.
    [ "$name" != ubuntu-26.04 ] || memory=1536
}

# A router with its usual firewall: LAN on the first card, and we are on the side of the internet.
prepare_openwrt() {
    gunzip -c "/images/$name" >disk.img 2>/dev/null
    local start sectors
    read -r start sectors < <(sfdisk -J disk.img | jq -r '.partitiontable.partitions | .[] | select(.node | endswith("img2")) | "\(.start) \(.size)"')
    dd if=disk.img of=root.img bs=512 skip="$start" count="$sectors" status=none
    cat >setup <<'END'
uci -q get network.wan >/dev/null || uci batch <<EOF
set network.wan=interface
set network.wan.device=eth1
set network.wan.proto=dhcp
EOF
uci batch <<EOF
add firewall rule
set firewall.@rule[-1].name=lab-ssh
set firewall.@rule[-1].src=wan
set firewall.@rule[-1].proto=tcp
set firewall.@rule[-1].dest_port=22
set firewall.@rule[-1].target=ACCEPT
EOF
uci commit
END
    cp $work/key.pub keys
    chmod 600 keys
    debugfs -w root.img -R "write setup /etc/uci-defaults/99-lab" 2>/dev/null
    debugfs -w root.img -R "write keys /etc/dropbear/authorized_keys" 2>/dev/null
    dd if=root.img of=disk.img bs=512 seek="$start" conv=notrunc status=none
    machine+=(-drive file=disk.img,if=virtio,format=raw)
    machine+=(-netdev user,id=lan,restrict=on -device virtio-net-pci,netdev=lan)
    memory=256
}

on() { ssh -o LogLevel=ERROR -i $work/key -o BatchMode=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=3 -o ServerAliveInterval=3 "root@$ip" "PATH=\$PATH:/usr/local/bin; $1"; }
boot_id() { on 'cat /proc/sys/kernel/random/boot_id'; }
restarted() { local now; now=$(boot_id) && [ "$now" != "$before" ]; }

is_service() {
    on 'pidof meshnet-agent && meshnet status; [ $? = 0 ] || [ $? = 4 ] || exit 1
if [ -d /run/systemd/system ]; then systemctl is-active meshnet-agent && systemctl is-enabled meshnet-agent
elif [ -d /run/openrc ]; then rc-service meshnet-agent status && rc-update show default | grep meshnet-agent
else /etc/init.d/meshnet-agent running && /etc/init.d/meshnet-agent enabled; fi'
}
joined() {
    address=$(address_of "$device")
    [ -n "$address" ] && on "ip -4 addr show meshnet0 | grep 'inet $address/' && meshnet status"
}
knows_peer() { on 'meshnet peers' | tee -a /dev/stderr | grep -Eq '^ *peer .*(direct|relay)'; }
ping_out() { on "ping -c 4 -W 3 $(address_of peer)" | tee -a /dev/stderr | grep -Eq '4 (packets )?received'; }
ping_in() { peer ping -c 4 -W 3 "$address" | tee -a /dev/stderr | grep -q '4 received'; }

# Each check counts only if those before it were good.
check() { # <seconds> <command>
    [ -z "$failed" ] || { row+=" – |"; return; }
    echo "== $2"
    if within "$1" "$2"; then row+=" yes |"; else
        row+=" **NO** |" failed=$2
    fi
}

install_it() {
    on 'cat >/tmp/meshnet.tar.gz' <"/packages/meshnet-linux-$cpu.tar.gz" &&
        on "cd /tmp && tar -xzf meshnet.tar.gz && ./meshnet/install.sh '$(cat $work/space)' $device"
}

one() {
    name=$1 ip=$net.$2
    local mac
    mac=52:54:00:00:00:$(printf %02x "$2")
    read -r _ cpu kind _ < <(grep "^$name " $here/systems.txt)
    device=${name//./-} failed='' row='' address=''
    mkdir "$work/$name" && cd "$work/$name" || exit 1
    : >"/logs/$name.log"
    exec >>"/logs/$name.log" 2>&1
    # Real hardware where it is the same CPU. Otherwise everything is computed, and slow.
    if [ "$cpu" = x64 ]; then
        machine=(qemu-system-x86_64 -accel kvm -cpu host) patience=180
    else
        machine=(qemu-system-aarch64 -M virt -accel "tcg,thread=multi" -cpu cortex-a76
            -bios /usr/share/qemu-efi-aarch64/QEMU_EFI.fd) patience=900
    fi
    "prepare_$kind"
    ip tuntap add "tap$2" mode tap
    ip link set "tap$2" master br0 up
    "${machine[@]}" -smp 2 -m "$memory" -display none -serial "file:/logs/$name.console.log" \
        -device virtio-rng-pci -netdev "tap,id=net,ifname=tap$2,script=no,downscript=no" \
        -device "virtio-net-pci,netdev=net,mac=$mac" &
    local qemu=$! system
    if within "$patience" on true; then
        system=$(on '. /etc/os-release; v=$(cat /etc/alpine-release 2>/dev/null); echo "$NAME ${v:-${VERSION:-$VERSION_ID}} | $(uname -r) | $(uname -m) | $(cat /proc/1/comm)"')
        check 0 install_it
        check 10 is_service
        check 60 joined
        check 60 knows_peer
        check 60 ping_out
        check 30 ping_in
        before=$(boot_id)
        on reboot
        check "$patience" restarted
        check 120 is_service
        check 60 joined
        check 60 ping_out
        check 30 ping_in
        on 'journalctl -u meshnet-agent --no-pager || cat /var/log/meshnet-agent.log || logread -e meshnet' 2>/dev/null
    else
        system="$name | – | – | –" row=' **did not start** |' failed=boot
    fi
    kill $qemu
    echo "| $system |$row" >>"/logs/table-$cpu.md"
    [ -z "$failed" ]
}

if [ "$1" = --one ]; then
    one "$2" "$3"
    exit
fi
cpu=$1
shift
surroundings
for name in "$@"; do
    url=$(awk -v n="$name" '$1 == n { print $4 }' $here/systems.txt)
    [ -e "/images/$name" ] || { curl -sSfL --retry 3 -o "/images/$name.part" "$url" && mv "/images/$name.part" "/images/$name"; } || exit 1
done
{
    echo '| System | Kernel | CPU | PID 1 | installed | runs | joined | knows peer | ping out | ping in | restarted | runs | joined | ping out | ping in |'
    echo '|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|'
} >"/logs/table-$cpu.md"
number=100
for name in "$@"; do echo "$name $number"; number=$((number + 1)); done |
    xargs -P "$([ "$cpu" = x64 ] && echo 5 || echo 3)" -L 1 bash "$0" --one
