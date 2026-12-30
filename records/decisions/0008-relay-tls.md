# 0008: TLS for the relay

**Status:** accepted, 2026-12-30. **Feature:** `crates/tls`, `apps/relay`, `crates/connectivity`

## Question
How does a device know that it talks to its own relay, when the relay may have no domain name?

## Compared

| How the relay is recognised | For | Against |
|---|---|---|
| **SHA-256 of its own certificate, in the config** | No domain, no authority; works with a bare IP; identity is a key, as everywhere in MeshNet | A new key means new configs, so a list of pins is accepted |
| **Public authority** (webpki-roots), second choice | Usual tools; renewal without touching devices | Domain and renewal needed |
| Private authority | Renew freely | One more secret to protect |
| Raw public keys (RFC 7250) | Purest form | Ordinary tools cannot inspect it |

| Library | For | Against |
|---|---|---|
| **rustls 0.23 + ring** | ring is in our program already, through boringtun | No post-quantum key exchange, for which rustls marks it as deprecated since 0.23.48; last ring release in March 2025 |
| rustls + aws-lc-rs | Recommended by rustls, post-quantum | A second large crypto library |
| native-tls | The system's own | Different on each system |

## Decision
rustls with ring, TLS 1.3 only. The relay makes one certificate without an end date; devices pin it. Dates and names count only with `public-ca`. A config without `tls`, or a relay without `--tls` or `--no-tls`, is an error: there is never a silent fallback. Sessions are not resumed, because that would skip the check.

The code is a crate of its own, `crates/tls`. Making certificates sits behind its feature `server`, so the agent does not contain it.

**The login is not bound to the TLS session.** Binding would stop a man in the middle from passing a login on, but with a pin there is no such middle, and the signature already names the relay. It would break relays behind a proxy that opens TLS. iroh binds, and needs our kind of login as a fallback for that reason.

## Revisit if
- Two relays may share a name, or logins carry more than "this is my key": then bind the login.
- The tunnel becomes post-quantum, ring stays without releases, or rustls 0.24 drops it: change the provider, one function in `crates/tls`.
- Configs are distributed by the control server: it can also spread new pins.
