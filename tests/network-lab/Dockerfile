# The lab for the live demos: root, network namespaces and packet tools, but not this
# computer's network. Rust comes from the computer itself, see run.sh.
FROM ubuntu:24.04
RUN apt-get update -q \
 && DEBIAN_FRONTEND=noninteractive apt-get install -qy --no-install-recommends \
    build-essential nftables iptables iproute2 iputils-ping tcpdump conntrack iperf3 curl \
    openssl python3 python3-cryptography procps util-linux \
 && rm -rf /var/lib/apt/lists/*
