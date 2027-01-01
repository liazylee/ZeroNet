# Known limits

State of 1.0, 2027-01-01. Delete a line when it is no longer true. The short list for the owner is in the [overview](../guide/1-项目概览.md); what shall be done about it in the [roadmap](../guide/5-待办与路线图.md).

## Not proven

- Devices behind **different real home routers**. All three trial devices were in one home network, Linux as WSL2 on the Windows computer. NAT, IPv6 between networks, moving to another network and routers that forward a port were only simulated. What to try: [connectivity.md](connectivity.md#to-be-tried-in-the-real-world).
- **Installers 0.2.0 on Windows 10 and 11** and on the owner's Mac, opened by double click: warnings, pages, window at the end. Only Windows Server 2022/2025, macOS 15/26 and Ubuntu 24.04, by script.
- **Restart** of a real computer with 0.2.0 (the Mac did reconnect, with 0.1.0. With FileVault nothing starts before somebody unlocks the disk). Sleep and wake, change of Wi-Fi.
- 72 hours without stopping; the longest heavy run took about 4 minutes. More than three devices; hundreds only for the waiting of devices at the server (300).
- The admin's page behind the real Cloudflare, in other browsers than Chrome, on a phone.
- A gateway at a real site, on Wi-Fi, and its route on Windows. `meshnet-agent run` with a real card on Windows and macOS.
- A public certificate in the relay or control server itself (nginx with one works).
- **No security expert has reviewed any of this.**

## Not safe

**Server and admin**
- The server is trusted completely: whoever controls it can add devices and give them every right.
- Admins can do everything in all spaces, also those of other accounts, and read their keys. Whoever can change the page on its way can take token and password when they are typed.
- A proxy that reads along (Cloudflare) can try passwords against a signed request at home. Only a long random password is safe from that; only the page asks for 12 characters.
- Whoever knows the name of an account can keep it out of the page with 10 wrong tries a minute. Without a name, about 700 requests a second keep everybody out, which nginx allows only to some 70 addresses together. The token always works.
- An invitation stays in the history of the browser that opened it. It is worth nothing once it was used.
- A script that got into the page could use a key that the browser keeps to change the password or, for an admin, to invite somebody.
- Somebody who was removed still knows the keys of their spaces. Replace those keys.
- A refusal is not signed: whoever controls the proxy can switch managed devices off. They gain no access.
- `control.db` holds the server's key in clear. The log is protected against our mistakes, not against whoever can write the file.
- Strangers can take all 900 places for up to 15 s at a time, again and again; one member a quarter of them. The relay's 1,000 places for 5 s. There is no limit per address.
- An old backup is not noticed by the server, because our agent does not name the version it has. Agents that have run since notice and refuse it until `restored` was run; one that has restarted knows nothing newer and believes it.

**Devices**
- Keys and `spaces.json` lie in clear on the disk, readable by administrators only. `meshnet-agent connect` on Windows leaves them with the folder's rights.
- The agent runs as root or LocalSystem all the time.
- Without a card, packets for the virtual network leave unencrypted by the ordinary way: during a pause, after leaving, when the program has ended, and **after a start until the server has let the device in**, or while another network here is in the way. So also if a computer restarts while the server is down.
- If another program changes the address or route of the card, `run` repairs it within about 5 s, **the service does not**. `status` and `diagnose` do not show it. A wall for it: `ip route add unreachable <network> metric 4278198272`.
- An ordinary device believes a neighbour in its own LAN that writes a virtual source address on a packet (one packet, no conversation). Gateways drop that. Cure: `rp_filter=1`.
- On Windows and macOS any program of the person logged in can move the computer into another space.
- `meshnet join <key>` shows the key in the list of processes for up to 20 s, and in the shell's history.
- UDP: whoever was asked can keep the flow open and come back on the same two ports. TCP is safe from that.
- One permitted device could fill the flow table for everybody.

**What others see**
- Direct probes carry the sender's path id in clear. The relay sees who talks to whom, and the address lists, which name all IPv4 addresses of a computer and its IPv6 address. So do all peers. Cloudflare in front sees names, addresses, public keys and rules.
- Members of a space know the relay's address, and its DNS name shows it to everybody, also if the site is behind a proxy.

**Gateway**
- A rule for a whole published network includes the gateway's own address in it. Name single machines.
- On a bridge, machines of the published network can use the gateway as a router to places on the same bridge.
- Machines at the site see only the gateway, and can reach its programs at its virtual address.

## Does not work

**Network**
- IPv4 only inside the virtual network; IPv6 only carries it. No names, only addresses. ICMP errors such as "packet too big" are dropped; the card has MTU 1280 everywhere.
- If an IPv6 path becomes too narrow for full packets (1360 bytes) while it is in use, that shows only after up to 32 s.
- Hard NAT with a strict one on the other side stays on the relay without IPv6 or a forwarded port. UPnP is not supported, so many home routers cannot be asked. The app has no switch for port mapping, only `meshnet port-mapping`.
- Port mapping with a fixed `listen` port in a config file: after a crash, a PCP router may refuse for up to 2 h, until the old mapping ends. The service takes another port each time. On Windows with two default routes, the wrong router may be asked. On Linux and macOS a firewall on the computer itself must let the UDP port in; nobody opens it.
- A router that forgets a mapping within 15 s breaks the path whenever nobody talks; the first packets after that are lost for up to 1.6 s.
- Another network in which this computer has the same address as before is not noticed as one. Then a dead relay connection takes up to 30 s.
- If the clocks of *both* devices were set back, somebody with recordings can keep them apart.
- A relay connection that dies without a change of network is noticed after up to 30 s; after an outage it can take about 20 s until it is tried again.
- While somebody talks, probing a direct path costs what it did before: twice a second. Quiet, about 3 MB a day for each peer.

**Managed devices**
- **Networks behind gateways are left out.** They work only with config files and `meshnet-agent run`, which is no service: it does not survive a restart, and an installed service then takes the card. Only Linux can be a gateway. What is missing stands in the [contract](../../contracts/device-sync/README.md#networks-behind-a-gateway).
- One space at a time. Nothing is stored: a start needs the server.
- The server does not know whether devices reach each other, or whether they use their snapshot. "Online" means "asks the server".
- Leaving does not tell the server.
- With default rights the relay's list grows with the square: 200 devices, 19,900 lines.

**Server**
- Relay and control server must be on one computer: the list of pairs is a file.
- No renaming of a space or an account, no change of a space's addresses; the first one cannot be deleted. A space belongs to one account and cannot be given to another; when the account is removed, only admins can use it. 32 spaces for all accounts together, so seven users with 5 each do not fit. No second factor. No page for published networks. Accounts exist on the page only, `meshnet-admin` has the token. `meshnet-admin` cannot rename or reject devices; the page can.
- The relay prints traffic every 2 s, about 100 MB a day for 40 pairs (sent to nowhere by our service file). No limit on bandwidth.
- Two devices that keep breaking a connection can fill the agent's log with `path is` / `no path`.

**Gateway**
- UDP answers over 1252 bytes are lost (fragments carry no ports). This matters for cameras; use TCP.
- Containers on a gateway are reachable at its virtual address only, and begin nothing in the mesh.
- A firewall that refuses by a rule instead of by default, or through `iptables-legacy`, is not recognised. `nft` must be 0.9.1 or newer.
- `via inet6` routes count as directly connected, `throw` routes as networks of our own, and an `unreachable` route in the table `default` keeps the way closed.
- If another program overwrites our `tag` and the agent is killed within 5 s, forwarding stays on until a reboot.

**Programs**
- No known publisher signs the installers. No update by itself, no icon beside the clock, no Windows on ARM, no Intel Macs.
- Linux packages are for x64 and ARM64, not for 32-bit ARM or MIPS (many cheap routers). `install.sh` needs systemd, OpenRC or procd, so not runit (Void) or SysV init (Devuan).
- ARM64 was tried in emulated machines only, never on a real board.
- With OpenRC and procd the agent is root without the limits that our systemd unit sets. `meshnet` still advises `systemctl` there.
- Going back after a failed upgrade starts and enables the service also if somebody had switched it off. On OpenWrt, `install.sh` also commits changes of the firewall that the admin had not committed yet. If OpenRC's `supervise-daemon` was killed, the orphaned agent must be ended by hand before an upgrade.
- A new firmware of OpenWrt (`sysupgrade`) removes the programs and `kmod-tun`, and the keys unless `/etc/meshnet-agent` stands in `/etc/sysupgrade.conf`.
- If the Windows service crashed within the minute before an upgrade, Windows may start it again while files are replaced. Only read, never seen.
- Explanations from the service are in English, also in the Chinese window.
- Counters of `status` begin at the start of the agent, and do not say who was refused.
- 32 silent local clients can keep others from asking or commanding for seconds. Traffic is not affected.
