# The Linux package on many systems

Starts the official image of each system in [`systems.txt`](systems.txt) in a virtual machine, with its own kernel and its own service manager, installs the package like a person would, and looks whether it works:

1. `install.sh <key> <name>` succeeds.
2. The agent runs, as a service that starts with the system.
3. The server has let the device in, and the card has its address.
4. `meshnet peers` shows a path to another device.
5. Four pings out of four pass in each direction, through the virtual network.
6. After a restart of the system all of that is true again, without help.

```sh
tests/platform/linux/run.sh <folder with the packages> <folder with meshnet-control and meshnet-relay>
tests/platform/linux/run.sh target/packages target/release alpine-3.24 openwrt-25.12   # only these
```

It needs Docker and `/dev/kvm`, about 7 GB of memory, 14 GB for the images in the volume `meshnet-images`, and the package for x64 in any case, for the other device. Nothing is installed on the computer. The servers must run on Ubuntu 24.04. All 20 systems take about 13 minutes, most of it for ARM64. The table and what each system said are in `target/machines`.

ARM64 is computed by QEMU on a computer with x64. The kernel and programs are the real ones, but it is slow, and no real board.

The OpenWrt machines are routers with their usual firewall, and the other device is on the side of the internet. Only SSH is opened there, for us.
