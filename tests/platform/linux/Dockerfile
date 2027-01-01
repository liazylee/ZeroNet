# Virtual machines in a container, so that nothing has to be installed on the computer.
FROM ubuntu:24.04
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \
    ca-certificates curl dnsmasq-base fdisk genisoimage iproute2 iputils-ping jq nftables openssh-client \
    qemu-efi-aarch64 qemu-system-arm qemu-system-x86 qemu-utils ipxe-qemu seabios \
    && rm -rf /var/lib/apt/lists/*
