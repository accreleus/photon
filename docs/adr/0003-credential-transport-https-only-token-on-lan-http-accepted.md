---
status: accepted
---

# Credentials go only over https; the bearer token may travel over an acknowledged-LAN http link

Photon sends credentials only to an https base URL. Credentials here means the login, register,
password-change and setup-claim bodies. The core refuses these routes locally, before any bytes
leave the client, whenever the server URL is not `https://` with a host, whatever the LAN
acknowledgement says. The earlier exception, which let a password go over explicit `http://` plus
the LAN acknowledgement, is removed (ACC-128, PR #299). The core's reqwest clients (Linux shell and
harness) follow redirects only same-origin and https to https, and since ACC-131 the Apple shells'
redirect policy makes the same decision. The core also binds the declared server URL to the base
URL the shell's transport reports, and refuses credentials when the two name different origins
(ACC-131).

The bearer token is handled differently. Since ACC-128, new tokens are issued only over https.
Tokens restored from before ACC-128 may have been issued over acknowledged-LAN http. Photon still
attaches the bearer token to authenticated requests against an `http://` server that the person
explicitly acknowledged as a LAN server. On that link the token travels in clear, and so do the
signaling tokens it mints. The owner accepted this risk on 2026-11-14 (ACC-130).

The supported secure path for a LAN install is https with the server's self-signed certificate
pinned. The certificate offer (`fetch_certificate_offer`) only fetches the certificate. The person
has to compare its fingerprint with the one the server logs before pinning it, because nothing is
pinned automatically. Once pinned, the same pin covers the control plane and the WSS signaling
connection (`core/src/tls_pin.rs`).

## Considered options

- Gate every authenticated request on https. Rejected: once signed in, `http://` installs become
  unusable. That is "https only" in practice without saying so, and it breaks restore for
  existing LAN setups.
- Gate only the signaling-token route. Rejected: the bearer token still goes out in clear on every
  other call, and it can mint new signaling tokens, so this adds friction without closing the
  exposure.
- Accept and document. Chosen. The exposure is confined to a network the person explicitly
  acknowledged, and https with a pinned certificate is one step away.

## Consequences

- Anyone who can observe the acknowledged LAN segment can capture the bearer token and use it
  until the user logs out, changes their password or revokes the device. A token minted with a
  `device_key` (ACC-127) can be revoked for that device alone (`DELETE /v1/me/devices/{id}`). That
  is a manual step, and a token issued without a `device_key` cannot be revoked per device.
- Signaling tokens are single-use with a short TTL (60 s by default), so replaying a captured
  token is mostly a race. The lasting exposure is the bearer token.
- The LAN acknowledgement copy in the shells says that the session token is visible on that
  network (ACC-131).
- Revisit this decision if Quasar starts issuing long-lived tokens, or if http installs become
  reachable from outside the LAN.
