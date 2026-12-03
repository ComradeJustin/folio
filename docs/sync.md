# Sync between devices

Run a relay on a host that the devices can connect to.

```sh
folio relay --listen 0.0.0.0:7878 --data ~/folio-relay
```

In the vault, press `Space y s`. Then type the relay address. As an alternative, run `folio sync start --relay relay.example.org:7878`. On the other device, press `Space v`. Then select “Join by pairing code”. As an alternative, run `folio sync join CODE ~/notes`.

Protect the pairing code as you protect a password. `Space y c` shows the pairing code again. `Space y x` stops sync on this device.

The local daemon syncs while a frontend runs. It also syncs while `folio daemon` runs independently. To see the progress, look in Settings or run `folio sync status`.

Notes, the paths and the history of notes, and linked attachments go through the relay. Local settings, plugins, conversations, and the key stay in `.folio/`. If one device deletes a note, the other devices also delete it. If one device deletes an attachment, the other devices keep their copies. The daemon does not sync files without a link from a note. The daemon also does not sync changes that are larger than the frame limit of the relay.

When you join a vault in a folder that already has notes, identical copies at the same path become one note. If two notes at that path are different, the older note keeps the name. The other note gets the name of the source device, for example `inbox (from laptop).md`. The same rule applies when two devices independently create a note at the same path.

## On the same network

A vault does not need a relay. To sync without a relay, press `Space y n`, or run `folio sync start` without `--relay`. The pairing code then contains only the key. Other devices use this pairing code to join, as with a relay.

While the window or the daemon of the vault runs, the devices of the vault search for each other. The devices on the same network stay in sync. A vault with a relay does the same while its devices cannot connect to the relay. The vault uses the relay again when the relay answers.

At intervals of approximately two seconds, a device sends an announcement. The device seals the announcement with the vault key. The announcement goes to a multicast group and to the broadcast address of each network, on UDP port 47076. One of the devices that find each other runs a relay inside folio for that vault only. The other devices connect to this relay.

`folio sync status` and the Sync row show which devices are nearby. They can also show that the device continues to search, or that it found no devices.

- Two devices must run folio on the same network at the same time. Nothing keeps the changes while the other device is absent.
- On the first use, Windows asks if folio can accept connections. Let folio accept connections on private networks. If you refuse, the device can still find the other devices and join them. But the device cannot host the vault for them.
- The host device keeps a sealed copy of the data that it passed on. This copy is in `.folio/sync/host`. The copy only becomes larger until `folio sync stop` removes it.
- Discovery uses IPv4 multicast and broadcast. Discovery does not go across subnets or VPNs. It also does not work on guest Wi-Fi that isolates devices.
- `FOLIO_NEARBY=off` switches discovery off. `FOLIO_NEARBY=here` limits discovery to the vaults that are open on the same device. Cargo sets `off` for builds and tests through `.cargo/config.toml`. `cargo test -p folio-sync -- --ignored` runs the one test that uses the real network.
- The only tests of discovery were between vaults on one device.

## Privacy and recovery

The first device makes a random 32-byte vault key. Devices share the key through the pairing code. Devices keep the key in `.folio/sync.json`. On Unix, this file is private to your user. On Windows, this file inherits the permissions of your profile.

Any person who can read the key can read and change the synced contents of the vault. To remove a device from the sync group, stop sync on the other devices. Then start a new sync group with a new key.

Folio uses HKDF-SHA256 to derive a relay room ID, an access token and an encryption key. The relay receives the room ID and the token, and stores a hash of the token. Devices encrypt and authenticate content with XChaCha20-Poly1305 before they send it. Devices bind each message to its vault and its type. Devices encrypt note contents, paths, labels, attachments and device names. This protocol has no independent security audit.

The relay can see device addresses, connection times, message sizes and repeated attachments. It can delay, replay or discard messages. Devices handle duplicate messages and messages that arrive in the incorrect sequence. But devices cannot find all omitted changes.

The relay connection uses plain TCP. An observer can see the room ID and the token. An observer can also download encrypted messages. An observer can also upload invalid messages that use relay storage. To protect the connection, use a private network such as WireGuard, or a tunnel such as SSH or stunnel. A TLS reverse proxy also needs a TLS endpoint on the client side.

On the same network, an announcement shows only that a device runs folio and searches for other devices. An announcement does not show which vault or which device it is. The connection to the host device is the same plain-TCP relay connection as in the paragraph above.

Keep a backup of the vault and of its key. If a device has no local copy and no key, it cannot recover the notes from the relay.
