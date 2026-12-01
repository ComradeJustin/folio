# Sync between devices

Run a relay on a host the devices can reach.

```sh
folio relay --listen 0.0.0.0:7878 --data ~/folio-relay
```

In the vault, press `Space y s` and enter the relay address, or run `folio sync start --relay relay.example.org:7878`. On the other device choose “Join by pairing code” from `Space v`, or run `folio sync join CODE ~/notes`. Treat the pairing code like a password. `Space y c` shows it again and `Space y x` stops syncing on this device.

The local daemon syncs while a frontend is running, or while `folio daemon` is running independently. Check progress in Settings or with `folio sync status`. Notes, their paths and history, and linked attachments travel through the relay. Local settings, plugins, conversations, and the key stay under `.folio/`. Note deletions propagate. Deleting an attachment leaves other devices’ copies in place. Unlinked files and changes larger than the relay's frame limit are skipped.

When joining a folder that already has notes, identical copies at the same path become one note. If two notes at that path differ, the older one keeps the name. The other gets the source machine's name, for example `inbox (from laptop).md`. The same rule applies when two devices independently create a note at the same path.

## Privacy and recovery

The first device generates a random 32-byte vault key. Devices share it through the pairing code and keep it in `.folio/sync.json`. The file is private to your user on Unix and inherits your profile permissions on Windows. Anyone who can read the key can read and change the vault's synced contents. To stop sharing with a device, stop sync on the other devices and start a new sync group with a fresh key.

Folio uses HKDF-SHA256 to derive a relay room ID, an access token and an encryption key. The relay receives the room ID and token and stores a hash of the token. Devices encrypt and authenticate content with XChaCha20-Poly1305 before sending it, binding each message to its vault and type. Note contents, paths, labels, attachments and device names are encrypted. This protocol has not had an independent security audit.

The relay can observe device addresses, connection times, message sizes and repeated attachments. It can delay, replay or discard messages. Devices handle duplicates and messages arriving out of order, but cannot detect every omitted change.

The relay connection uses plain TCP. An observer can see the room ID and token, download encrypted messages and upload invalid ones that consume relay storage. To protect the connection, use a private network such as WireGuard or a tunnel such as SSH or stunnel. A TLS reverse proxy requires a TLS endpoint on the client side as well.

Keep a backup of the vault and its key. A device with neither a local copy nor the key cannot recover the notes from the relay.
