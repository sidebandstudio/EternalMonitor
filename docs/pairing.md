# Pairing

The Windows host requires pairing by default. When an iPad asks to connect, the PC window shows a six-digit code to type on it. Scanning the QR code in the PC window skips that. A successful code entry rotates the displayed code. USB connections pair automatically through the trusted Apple device tunnel.

The host generates a nonzero 128-bit token with the operating system random source and stores it in the host settings. An iPad that pairs, with the six digits, the QR code or a cable, gets it in the answer. The iPad saves it in the Keychain under the host name and address, accessible while the device is unlocked and restricted to that device. Reconnecting sends the saved token; a rejected token opens the code sheet again.

The QR code has a key of its own, also 128 bits from the operating system random source, which is only kept in memory. It works like the six digits: it pairs an iPad, and the answer brings the token the iPad connects with from then on. The QR code shows a new key after one was used, when all iPads are forgotten, when the app starts, and after 10 minutes. The key shown before works for 2 more minutes, so an iPad that scanned it just before, or lost the answer and asks again, still gets in. A paired iPad doesn't notice any of this. While pairing is off, the QR code carries only the address.

"New code" (Settings → Advanced → Pairing code) replaces the displayed code without forgetting existing iPads. Settings → "Forget all iPads" regenerates the pairing token, forgets every paired iPad and ends the current authorized session. The iPad's "Forget paired PCs" removes its saved tokens; its next connection requires a code. Turning "Ask new iPads for a code" back on also ends any session established while pairing was disabled.

Five failed authorization attempts from one IP within 60 seconds block further code attempts from that IP for 60 seconds. The countdown does not restart for blocked retries. Existing token-authenticated connections and USB connections remain available. The host bounds address tracking and never evicts an active ban to admit another address.

Beside the limit per address, the host takes at most 10 wrong codes in 10 minutes from all addresses together. The 10th pauses code pairing for 10 minutes and changes the code. Retransmitted HELLOs and HELLOs without a code don't count. While code pairing is paused, paired iPads, QR codes and USB still connect, and an iPad that types a code is told to wait. The PC window says why the code is gone and offers Show a new code, which ends the pause with a new code.

An exact retransmission of an accepted HELLO receives the original ACK, so a lost ACK does not invalidate a successful code entry. Changed credentials or handshake fields require fresh authorization. Only the ACK of a new pairing, with the code, the QR code or over USB, contains the host token. An iPad that reconnects with its saved token gets an ACK without it and keeps the token it has. Failed and busy ACKs never contain the host token.

Pairing authorizes a connection. Between versions 0.4 and newer, media and control packets are encrypted with a key of the device's own. With an older version on either side they are not; use a trusted LAN or an encrypted network tunnel then. Anyone with the saved host settings or a captured token can authenticate until the token is regenerated, and anyone with the QR code for as long as its key works. Keep these private.

## Verification

Rust tests cover code rotation, the QR code's key and when it ends, token rejection and revocation, duplicate ACKs, USB trust, busy sessions, bounded per-IP limits and expiry, the limit across all addresses, and ACKs that carry the token only for a new pairing. A real UDP and software-encoder test decodes video after code pairing and reconnects with the returned token. Swift tests cover credential storage, code validation, cooldowns, QR parsing and stale ACK rejection. `scripts/e2e_pairing.sh` drives wrong-code entry, successful pairing, app restart with the real Keychain, and forgetting the saved host through XCUITest. Simulator builds use ad-hoc signing to provide the Keychain app identity.
