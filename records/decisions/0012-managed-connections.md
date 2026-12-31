# 0012. Managed device connections

Accepted 2026-12-31 for the three-device trial.

The first managed mode covers IPv4 device pairs. The file-based mode remains available. The [server contract](../../contracts/device-sync/README.md) and [gateway decision](0011-gateways-in-the-control-server.md) still apply.

* **Register again on each invocation.** A signed snapshot identifies the path key. Registration also rejects a replaced tunnel key. The agent computes the fingerprint locally and requires TLS before sending a request. One clock correction per request uses a fresh nonce. Only a signed answer to this request can start or renew a session.
* **Ask for a full snapshot every five seconds.** For three devices this fits the request budget and avoids a second renewal timer during long polls. The client remembers the generation and version in memory. A refusal, invalid reply or timeout ends the session early. Each request has a 30 second deadline including any retry. Registration and error bodies have a 16 KiB limit, snapshots 4 MiB. No cached configuration can restore access after restart.
* **Gate packet handling on elapsed time.** Measure from before the request with Linux boot time, Darwin's monotonic clock or Windows system ticks. Check again on receiving a packet and on engine ticks. An outstanding request cannot keep an expired engine running. Sleep and wake on hardware still need testing.
* **Replace the engine on a new position, retain the card.** The file watcher keeps old rules after a failed reload. A managed agent could thereby keep withdrawn access. Rebuilding costs a new handshake, even for an unrelated version change. A different virtual address or network requires restarting. The same position only renews the lease.
* **Accept private virtual networks only.** Reuse the config parser and engine checks. Give no remote party control over key filenames, listening addresses or local forwarding. Omit published networks and all subnet rules. Local consent and safe route replacement are future work. The probe option substitutes an ICMP endpoint for the card so the same encrypted path works without system privileges.
* **Bound UDP work.** On macOS two runs stopped returning pings after about ten seconds. Instrumentation showed even STUN sends waiting over 100 ms repeatedly. Direct nonblocking sends on the same socket let the driver continue servicing the relay and commands. An unavailable socket loses one datagram.

Rollback by stopping managed sessions and using an independently reviewed file configuration. Stop the test relay and server when finished. No database or protocol migration is needed. A removed card no longer intercepts traffic, so stop applications first.
