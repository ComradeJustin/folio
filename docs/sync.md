# Sync between devices

Devices sync through a relay you run, or with no relay while they are on the same network.

To use a relay, run it on a host the devices can reach.

```sh
folio relay --listen 0.0.0.0:7878 --data ~/folio-relay
```

In the vault, press `Space y s` and enter the relay address, or run `folio sync start --relay relay.example.org:7878`. On the other device choose “Join by pairing code” from `Space v`, or run `folio sync join CODE ~/notes`. Treat the pairing code like a password. `Space y c` shows it again and `Space y x` stops syncing on this device.

The local daemon syncs while a frontend is running, or while `folio daemon` is running independently. Check progress in Settings or with `folio sync status`. Notes, their paths and history, and linked attachments travel through the relay. Local settings, plugins, conversations, and the key stay under `.folio/`. Note deletions propagate. Deleting an attachment leaves other devices’ copies in place. Unlinked files and changes larger than the relay's frame limit are skipped.

When joining a folder that already has notes, identical copies at the same path become one note. If two notes at that path differ, the older one keeps the name. The other gets the source machine's name, for example `inbox (from laptop).md`. The same rule applies when two devices independently create a note at the same path.

## On the same network

A vault does not need a relay. Press `Space y n`, or run `folio sync start` without `--relay`; the pairing code then holds only the key. Other devices join with it as above. Whenever the vault's window or daemon runs, its devices look for each other, and those on the same network stay in step. A vault that has a relay does the same while the relay cannot be reached, and returns to the relay when it answers.

Every couple of seconds a device announces itself, sealed with the vault key, to a multicast group and to each network's broadcast address on UDP port 47076. One of the devices that find each other runs a relay for that vault alone inside folio, and the rest connect to it. `folio sync status` and the Sync row say who is nearby, that the device is still looking, or that nobody was found.

- Two devices have to run folio on the same network at the same time. Nothing holds changes while the other is away.
- On first use Windows asks whether folio may accept connections. Allow it on private networks. A refused device still finds and joins the others but cannot host the vault for them.
- The hosting device keeps a sealed copy of what it passed on in `.folio/sync/host`, which only grows until `folio sync stop` removes it.
- Discovery uses IPv4 multicast and broadcast. It does not cross subnets or VPNs, or work on guest Wi-Fi that isolates devices.
- `FOLIO_NEARBY=off` disables discovery, and `FOLIO_NEARBY=here` limits it to vaults open on the same machine. Cargo sets `off` for builds and tests through `.cargo/config.toml`; `cargo test -p folio-sync -- --ignored` runs the one test that uses the real network.
- Discovery has been tested only among vaults on one machine.

## Privacy and recovery

The first device generates a random 32-byte vault key. Devices share it through the pairing code and keep it in `.folio/sync.json`. The file is private to your user on Unix and inherits your profile permissions on Windows. Anyone who can read the key can read and change the vault's synced contents. To stop sharing with a device, stop sync on the other devices and start a new sync group with a fresh key.

Folio uses HKDF-SHA256 to derive a relay room ID, an access token and an encryption key. The relay receives the room ID and token and stores a hash of the token. Devices encrypt and authenticate content with XChaCha20-Poly1305 before sending it, binding each message to its vault and type. Note contents, paths, labels, attachments and device names are encrypted. This protocol has not had an independent security audit.

The relay can observe device addresses, connection times, message sizes and repeated attachments. It can delay, replay or discard messages. Devices handle duplicates and messages arriving out of order, but cannot detect every omitted change.

The relay connection uses plain TCP. An observer can see the room ID and token, download encrypted messages and upload invalid ones that consume relay storage. To protect the connection, use a private network such as WireGuard or a tunnel such as SSH or stunnel. A TLS reverse proxy requires a TLS endpoint on the client side as well.

On the same network, announcements reveal only that a device runs folio and is looking, not which vault or device it is. The connection to the hosting device is the same plain-TCP relay connection described above.

Keep a backup of the vault and its key. A device with neither a local copy nor the key cannot recover the notes from the relay.
