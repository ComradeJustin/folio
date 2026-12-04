//! A real relay on a real port of this machine, spoken to as devices speak
//! to it: by peers that keep to the protocol, and by peers that do not.

use std::{
    path::Path,
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use folio_core::DocId;
use folio_sync::{
    Keys, Limits, Relay, VaultKey,
    link::{self, Device, Inbound, LinkOptions, LogItem, Outbound, Trouble},
    proto::{self, Body, FromRelay, PROTOCOL, Refusal, ToRelay},
};
use futures::{SinkExt, StreamExt};
use serde_bytes::ByteBuf;
use tempfile::TempDir;
use tokio::{
    io::AsyncWriteExt,
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

async fn relay(data: &Path, limits: Limits) -> Relay {
    Relay::start("127.0.0.1:0", data, limits).await.unwrap()
}

fn keys() -> Keys {
    Keys::derive(&VaultKey::generate().unwrap())
}

/// A peer that says exactly what a test has it say.
struct Peer {
    incoming: proto::FrameReader<OwnedReadHalf>,
    outgoing: proto::FrameWriter<OwnedWriteHalf>,
}

impl Peer {
    async fn connect(relay: &Relay) -> Peer {
        let stream = TcpStream::connect(relay.local_addr()).await.unwrap();
        let (read_half, write_half) = stream.into_split();
        Peer {
            incoming: proto::reader(read_half, 1 << 30),
            outgoing: proto::writer(write_half, 1 << 30),
        }
    }

    async fn say(&mut self, message: ToRelay) {
        let frame = proto::encode(&message).unwrap();
        self.outgoing.send(frame).await.unwrap();
    }

    /// What the relay says next, or nothing if it has hung up.
    async fn hear(&mut self) -> Option<FromRelay> {
        let waiting = tokio::time::timeout(Duration::from_secs(10), self.incoming.next());
        let frame = waiting
            .await
            .expect("the relay said nothing for ten seconds");
        Some(proto::decode(&frame?.ok()?).unwrap())
    }

    async fn hello(&mut self, keys: &Keys) -> Option<FromRelay> {
        self.say(ToRelay::Hello {
            protocol: PROTOCOL,
            room: ByteBuf::from(keys.room().to_vec()),
            token: ByteBuf::from(keys.token().to_vec()),
        })
        .await;
        self.hear().await
    }

    /// Enter a room and hear all there is in it. Returns what there was.
    async fn enter(relay: &Relay, keys: &Keys) -> (Peer, Vec<(u64, Vec<u8>)>) {
        let mut peer = Peer::connect(relay).await;
        let welcome = peer.hello(keys).await;
        assert!(
            matches!(welcome, Some(FromRelay::Welcome { .. })),
            "{welcome:?}"
        );
        peer.say(ToRelay::Since { after: 0 }).await;
        let mut entries = Vec::new();
        loop {
            match peer.hear().await {
                Some(FromRelay::Entry { seq, data }) => entries.push((seq, data.into_vec())),
                Some(FromRelay::UpToDate { head }) => {
                    assert_eq!(head, entries.len() as u64);
                    return (peer, entries);
                }
                other => panic!("expected the log, heard {other:?}"),
            }
        }
    }

    async fn append(&mut self, id: u64, data: &[u8]) -> Option<FromRelay> {
        self.say(ToRelay::Append {
            id,
            data: ByteBuf::from(data.to_vec()),
        })
        .await;
        self.hear().await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_one_device_appends_the_others_hear_and_a_late_one_catches_up() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let keys = keys();

    let (mut one, before) = Peer::enter(&relay, &keys).await;
    let (mut two, _) = Peer::enter(&relay, &keys).await;
    assert!(before.is_empty(), "a room starts empty");

    // Whoever appended is told where it went; the other is sent it.
    let stored = one.append(7, b"first").await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 7, seq: 1 })
    ));
    let heard = two.hear().await;
    assert!(
        matches!(&heard, Some(FromRelay::Entry { seq: 1, data }) if data.as_ref() == b"first"),
        "{heard:?}"
    );
    let stored = two.append(1, b"second").await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 1, seq: 2 })
    ));
    let heard = one.hear().await;
    assert!(
        matches!(&heard, Some(FromRelay::Entry { seq: 2, data }) if data.as_ref() == b"second")
    );

    // A device that comes later is sent all of it, in order; and one that
    // was away, what it missed.
    let (_late, all) = Peer::enter(&relay, &keys).await;
    assert_eq!(all, [(1, b"first".to_vec()), (2, b"second".to_vec())]);
    let mut back = Peer::connect(&relay).await;
    back.hello(&keys).await.unwrap();
    back.say(ToRelay::Since { after: 1 }).await;
    let heard = back.hear().await;
    assert!(
        matches!(&heard, Some(FromRelay::Entry { seq: 2, data }) if data.as_ref() == b"second")
    );
    assert!(matches!(
        back.hear().await,
        Some(FromRelay::UpToDate { head: 2 })
    ));

    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_rooms_are_kept_apart() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let rooms: Vec<Keys> = (0..5).map(|_| keys()).collect();

    let mut peers = Vec::new();
    for (number, keys) in rooms.iter().enumerate() {
        let (mut peer, _) = Peer::enter(&relay, keys).await;
        peer.append(1, format!("room {number}").as_bytes())
            .await
            .unwrap();
        peers.push(peer);
    }
    for (number, keys) in rooms.iter().enumerate() {
        let (_, entries) = Peer::enter(&relay, keys).await;
        assert_eq!(entries, [(1, format!("room {number}").into_bytes())]);
    }
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused_and_learns_nothing() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let keys = keys();
    let (mut member, _) = Peer::enter(&relay, &keys).await;
    member.append(1, b"sealed").await.unwrap();

    // The room's name, which someone watching the network could have
    // seen, with a token that is not the room's.
    let mut stranger = Peer::connect(&relay).await;
    stranger
        .say(ToRelay::Hello {
            protocol: PROTOCOL,
            room: ByteBuf::from(keys.room().to_vec()),
            token: ByteBuf::from(vec![0; 32]),
        })
        .await;
    assert!(matches!(
        stranger.hear().await,
        Some(FromRelay::Refused(Refusal::Token))
    ));
    // That is all it is told, and it is hung up on: it cannot ask for the
    // log, and nothing of the room was sent with the refusal.
    assert!(stranger.hear().await.is_none());

    // Another key altogether is another room, with nothing in it.
    let (_, entries) = Peer::enter(&relay, &self::keys()).await;
    assert!(entries.is_empty());

    // And the room is as it was for those who belong to it.
    let (_, entries) = Peer::enter(&relay, &keys).await;
    assert_eq!(entries, [(1, b"sealed".to_vec())]);
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_the_protocol_ends_only_the_connection_that_said_it() {
    let data = TempDir::new().unwrap();
    let limits = Limits {
        max_frame: 64 * 1024,
        ..Limits::default()
    };
    let relay = relay(data.path(), limits).await;
    let keys = keys();
    let (mut steady, _) = Peer::enter(&relay, &keys).await;

    // Bytes that are no frame at all; a frame that says it is a gigabyte
    // long; a frame of something that is no message.
    for garbage in [
        &b"GET / HTTP/1.1\r\nHost: relay\r\n\r\n"[..],
        &[0x40, 0, 0, 0, 1, 2, 3][..],
        &[0, 0, 0, 3, 0xc1, 0xc1, 0xc1][..],
        &[0xff; 4096][..],
    ] {
        let mut stream = TcpStream::connect(relay.local_addr()).await.unwrap();
        let _ = stream.write_all(garbage).await;
        let (read_half, _write_half) = stream.into_split();
        let mut incoming = proto::reader(read_half, 1 << 20);
        // It is refused or hung up on; either way it is over.
        while let Ok(Some(Ok(frame))) =
            tokio::time::timeout(Duration::from_secs(10), incoming.next()).await
        {
            let said: FromRelay = proto::decode(&frame).unwrap();
            assert!(matches!(said, FromRelay::Refused(_)), "{said:?}");
        }
    }

    // A peer that is in a room and then breaks the rules: a frame longer
    // than the relay takes, a message out of turn, something unreadable.
    let (mut long, _) = Peer::enter(&relay, &keys).await;
    long.say(ToRelay::Append {
        id: 1,
        data: ByteBuf::from(vec![7; 80 * 1024]),
    })
    .await;
    assert!(
        long.hear().await.is_none(),
        "too long a frame is hung up on"
    );

    let mut early = Peer::connect(&relay).await;
    early.hello(&keys).await.unwrap();
    let refused = early.append(1, b"before hearing the log").await;
    assert!(matches!(
        refused,
        Some(FromRelay::Refused(Refusal::Malformed))
    ));

    let (mut twice, _) = Peer::enter(&relay, &keys).await;
    twice.say(ToRelay::Since { after: 0 }).await;
    assert!(matches!(
        twice.hear().await,
        Some(FromRelay::Refused(Refusal::Malformed))
    ));

    let (mut unreadable, _) = Peer::enter(&relay, &keys).await;
    unreadable
        .outgoing
        .send(tokio_util::bytes::Bytes::from_static(&[0xc1, 0xc1, 0xc1]))
        .await
        .unwrap();
    assert!(matches!(
        unreadable.hear().await,
        Some(FromRelay::Refused(Refusal::Malformed))
    ));

    let mut newer = Peer::connect(&relay).await;
    newer
        .say(ToRelay::Hello {
            protocol: PROTOCOL + 1,
            room: ByteBuf::from(keys.room().to_vec()),
            token: ByteBuf::from(keys.token().to_vec()),
        })
        .await;
    assert!(matches!(
        newer.hear().await,
        Some(FromRelay::Refused(Refusal::Protocol))
    ));

    // None of which was added to the room, or is any trouble to a peer
    // that keeps to the rules.
    let stored = steady.append(9, b"still here").await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 9, seq: 1 })
    ));
    steady.say(ToRelay::Ping).await;
    assert!(matches!(steady.hear().await, Some(FromRelay::Pong)));
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_is_started_again_has_what_it_had() {
    let data = TempDir::new().unwrap();
    let first = relay(data.path(), Limits::default()).await;
    let keys = keys();
    let name = keys.blob_name(&[1; 32]);
    let (mut peer, _) = Peer::enter(&first, &keys).await;
    peer.append(1, b"one").await.unwrap();
    peer.append(2, b"two").await.unwrap();
    peer.say(ToRelay::BlobPut {
        id: 3,
        blob: ByteBuf::from(name.to_vec()),
        data: ByteBuf::from(b"a sealed file".to_vec()),
    })
    .await;
    assert!(matches!(
        peer.hear().await,
        Some(FromRelay::BlobStored { id: 3 })
    ));
    let epoch = |welcome: Option<FromRelay>| match welcome {
        Some(FromRelay::Welcome { epoch, head, .. }) => (epoch.into_vec(), head),
        other => panic!("{other:?}"),
    };
    let mut asking = Peer::connect(&first).await;
    let before = epoch(asking.hello(&keys).await);
    first.shutdown().await;
    assert!(peer.hear().await.is_none(), "stopping hangs up on everyone");

    let second = relay(data.path(), Limits::default()).await;
    // The room is the room it was, and its token is still its token.
    let mut asking = Peer::connect(&second).await;
    assert_eq!(epoch(asking.hello(&keys).await), before);
    let (mut peer, entries) = Peer::enter(&second, &keys).await;
    assert_eq!(entries, [(1, b"one".to_vec()), (2, b"two".to_vec())]);
    peer.say(ToRelay::BlobGet {
        id: 4,
        blob: ByteBuf::from(name.to_vec()),
    })
    .await;
    let blob = peer.hear().await;
    assert!(
        matches!(&blob, Some(FromRelay::Blob { id: 4, data: Some(data) }) if data.as_ref() == b"a sealed file")
    );
    let stored = peer.append(5, b"three").await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 5, seq: 3 })
    ));
    let mut stranger = Peer::connect(&second).await;
    stranger
        .say(ToRelay::Hello {
            protocol: PROTOCOL,
            room: ByteBuf::from(keys.room().to_vec()),
            token: ByteBuf::from(vec![9; 32]),
        })
        .await;
    assert!(matches!(
        stranger.hear().await,
        Some(FromRelay::Refused(Refusal::Token))
    ));
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blobs_are_kept_under_their_names_and_given_back() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let keys = keys();
    let (mut peer, _) = Peer::enter(&relay, &keys).await;
    let names: Vec<ByteBuf> = (0..3u8)
        .map(|n| ByteBuf::from(keys.blob_name(&[n; 32]).to_vec()))
        .collect();

    peer.say(ToRelay::BlobPut {
        id: 1,
        blob: names[0].clone(),
        data: ByteBuf::from(b"zero".to_vec()),
    })
    .await;
    assert!(matches!(
        peer.hear().await,
        Some(FromRelay::BlobStored { id: 1 })
    ));
    peer.say(ToRelay::BlobHas {
        id: 2,
        blobs: names.clone(),
    })
    .await;
    let have = peer.hear().await;
    assert!(
        matches!(&have, Some(FromRelay::BlobHave { id: 2, have }) if have == &[true, false, false])
    );
    peer.say(ToRelay::BlobGet {
        id: 3,
        blob: names[1].clone(),
    })
    .await;
    assert!(matches!(
        peer.hear().await,
        Some(FromRelay::Blob { id: 3, data: None })
    ));
    // Another room has no blob of that name.
    let (mut other, _) = Peer::enter(&relay, &self::keys()).await;
    other
        .say(ToRelay::BlobGet {
            id: 1,
            blob: names[0].clone(),
        })
        .await;
    assert!(matches!(
        other.hear().await,
        Some(FromRelay::Blob { id: 1, data: None })
    ));
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_room_holds_no_more_than_it_may_and_there_are_no_more_rooms_than_may_be() {
    let data = TempDir::new().unwrap();
    let limits = Limits {
        room_bytes: 1000,
        max_rooms: 2,
        ..Limits::default()
    };
    let relay = relay(data.path(), limits).await;
    let keys = keys();
    let (mut peer, _) = Peer::enter(&relay, &keys).await;

    let stored = peer.append(1, &[1; 600]).await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 1, seq: 1 })
    ));
    // What would take the room past what it may hold is not kept, as an
    // entry or as a blob; what still fits is.
    assert!(matches!(
        peer.append(2, &[2; 600]).await,
        Some(FromRelay::Full { id: 2 })
    ));
    peer.say(ToRelay::BlobPut {
        id: 3,
        blob: ByteBuf::from(vec![3; 32]),
        data: ByteBuf::from(vec![3; 600]),
    })
    .await;
    assert!(matches!(peer.hear().await, Some(FromRelay::Full { id: 3 })));
    let stored = peer.append(4, &[4; 100]).await;
    assert!(matches!(
        stored,
        Some(FromRelay::Appended { id: 4, seq: 2 })
    ));
    let (_, entries) = Peer::enter(&relay, &keys).await;
    assert_eq!(entries.len(), 2);

    // A second room is made; a third is not.
    Peer::enter(&relay, &self::keys()).await;
    let mut third = Peer::connect(&relay).await;
    assert!(matches!(
        third.hello(&self::keys()).await,
        Some(FromRelay::Refused(Refusal::Rooms))
    ));
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_says_nothing_is_hung_up_on() {
    let data = TempDir::new().unwrap();
    let limits = Limits {
        idle: Duration::from_millis(300),
        ..Limits::default()
    };
    let relay = relay(data.path(), limits).await;
    let keys = keys();

    // One that never says which room it is for;
    let mut mute = Peer::connect(&relay).await;
    assert!(matches!(
        mute.hear().await,
        Some(FromRelay::Refused(Refusal::Malformed))
    ));
    assert!(mute.hear().await.is_none());
    // one that enters a room and then goes quiet;
    let (mut quiet, _) = Peer::enter(&relay, &keys).await;
    assert!(quiet.hear().await.is_none());
    // and one that keeps saying it is there, which is kept.
    let (mut steady, _) = Peer::enter(&relay, &keys).await;
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        steady.say(ToRelay::Ping).await;
        assert!(matches!(steady.hear().await, Some(FromRelay::Pong)));
    }
    relay.shutdown().await;
}

// ---- devices' links -------------------------------------------------------

/// A link, and what it has told so far.
struct Linked {
    asks: tokio::sync::mpsc::UnboundedSender<Outbound>,
    told: Receiver<Inbound>,
    conn: u64,
    _root: TempDir,
}

impl Linked {
    fn start(relay: &str, key: &VaultKey, name: &str) -> Linked {
        let root = TempDir::new().unwrap();
        std::fs::create_dir_all(root.path().join(".folio/tmp")).unwrap();
        let device = Device {
            root: root.path().to_path_buf(),
            relay: relay.to_owned(),
            keys: Keys::derive(key),
            name: name.to_owned(),
        };
        let options = LinkOptions {
            retry: Duration::from_millis(50),
            retry_max: Duration::from_millis(200),
            connect: Duration::from_secs(5),
        };
        let (tell, told) = channel();
        let (asks, _task) = link::spawn(device, options, move |inbound| {
            let _ = tell.send(inbound);
        });
        Linked {
            asks,
            told,
            conn: 0,
            _root: root,
        }
    }

    fn root(&self) -> &Path {
        self._root.path()
    }

    /// What the link tells next, waiting for it as long as ten seconds.
    async fn hear(&mut self) -> Inbound {
        for _ in 0..1000 {
            if let Ok(inbound) = self.told.try_recv() {
                return inbound;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the link told nothing for ten seconds");
    }

    /// Wait to be let into the room, then ask for the log after `after`
    /// and hear all there is of it. Returns what the log said.
    async fn all_after(&mut self, after: u64) -> Vec<LogItem> {
        loop {
            match self.hear().await {
                Inbound::Connected { conn, .. } => {
                    self.conn = conn;
                    break;
                }
                Inbound::Lost { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        let conn = self.conn;
        self.asks.send(Outbound::Since { conn, after }).unwrap();
        let mut said = Vec::new();
        loop {
            let Inbound::Log { items, .. } = self.hear().await else {
                panic!("expected the log");
            };
            self.asks.send(Outbound::Next { conn }).unwrap();
            for item in items {
                if matches!(item, LogItem::CaughtUp { .. }) {
                    return said;
                }
                said.push(item);
            }
        }
    }

    /// The same, where all of it is entries that open: those entries.
    async fn catch_up(&mut self, after: u64) -> Vec<(u64, String, Body)> {
        let entry = |item| match item {
            LogItem::Entry { seq, envelope } => (seq, envelope.device, envelope.body),
            other => panic!("{other:?}"),
        };
        self.all_after(after).await.into_iter().map(entry).collect()
    }

    /// The next thing the log says.
    async fn log(&mut self) -> LogItem {
        loop {
            if let Inbound::Log { conn, mut items } = self.hear().await {
                assert_eq!(items.len(), 1);
                self.asks.send(Outbound::Next { conn }).unwrap();
                return items.remove(0);
            }
        }
    }
}

fn note(text: &str) -> Body {
    Body::Note {
        doc: DocId::generate(),
        update: ByteBuf::from(text.as_bytes().to_vec()),
        own: vec![1],
    }
}

/// Every file under a folder, read whole.
fn everything_in(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => found.extend(everything_in(&entry.path())),
            false => found.push((entry.path(), std::fs::read(entry.path()).unwrap())),
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn links_carry_entries_and_files_sealed_and_the_relay_holds_nothing_plain() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();
    let mut laptop = Linked::start(&address, &key, "laptop");
    let mut desk = Linked::start(&address, &key, "desk");
    assert!(laptop.catch_up(0).await.is_empty());
    assert!(desk.catch_up(0).await.is_empty());

    // An entry: the sender is told it is in the log, the other is given
    // it opened, with who sent it.
    let body = note("the quick brown fox jumps over the lazy dog");
    let (conn, tag) = (laptop.conn, 5);
    let append = Outbound::Append {
        conn,
        tag,
        body: body.clone(),
    };
    laptop.asks.send(append).unwrap();
    assert!(matches!(
        laptop.log().await,
        LogItem::Stored { seq: 1, tag: 5 }
    ));
    match desk.log().await {
        LogItem::Entry { seq: 1, envelope } => {
            assert_eq!(
                (envelope.device.as_str(), &envelope.body),
                ("laptop", &body)
            );
        }
        other => panic!("{other:?}"),
    }

    // A file: looked at, given to the relay, and fetched by the other.
    let picture = b"not really a picture, but the bytes of one: zebra crossing";
    std::fs::create_dir_all(laptop.root().join("assets")).unwrap();
    std::fs::write(laptop.root().join("assets/zebra.png"), picture).unwrap();
    let path = "assets/zebra.png".to_owned();
    let look = Outbound::Look {
        path: path.clone(),
        known: None,
    };
    laptop.asks.send(look).unwrap();
    let Inbound::Looked {
        seen: Some(seen), ..
    } = laptop.hear().await
    else {
        panic!("the file was not seen");
    };
    let hash = seen.hash;
    for _ in 0..2 {
        // (The second time the relay has it already, and says so.)
        let upload = Outbound::Upload {
            conn,
            path: path.clone(),
            hash,
        };
        laptop.asks.send(upload).unwrap();
        assert!(matches!(
            laptop.hear().await,
            Inbound::Uploaded {
                outcome: Ok(()),
                ..
            }
        ));
    }
    let at_desk = desk.conn;
    let fetch = |hash| Outbound::Fetch {
        conn: at_desk,
        path: path.clone(),
        hash,
        keep_as: None,
    };
    desk.asks.send(fetch(hash)).unwrap();
    let fetched = desk.hear().await;
    assert!(
        matches!(&fetched, Inbound::Fetched { outcome: Ok(placed), .. } if placed.hash == hash),
        "{fetched:?}"
    );
    assert_eq!(
        std::fs::read(desk.root().join("assets/zebra.png")).unwrap(),
        picture
    );
    // A file the relay has not got; and a file that is not what it was
    // said to be when it comes to be sent.
    desk.asks.send(fetch([9; 32])).unwrap();
    assert!(matches!(
        desk.hear().await,
        Inbound::Fetched {
            outcome: Err(Trouble::Missing),
            ..
        }
    ));
    let upload = Outbound::Upload {
        conn,
        path: path.clone(),
        hash: [8; 32],
    };
    laptop.asks.send(upload).unwrap();
    assert!(matches!(
        laptop.hear().await,
        Inbound::Uploaded {
            outcome: Err(Trouble::Changed),
            ..
        }
    ));

    // Nothing the relay keeps has any of it in the plain: not the text,
    // not the file, not the file's name, not the device's.
    let kept = everything_in(data.path());
    assert!(
        kept.len() >= 3,
        "a log, a blob, and what says what room it is"
    );
    for (file, bytes) in &kept {
        for plain in [
            &b"quick brown fox"[..],
            b"zebra",
            b"assets",
            b"laptop",
            b"desk",
        ] {
            assert!(
                !bytes.windows(plain.len()).any(|window| window == plain),
                "{} holds {:?}",
                file.display(),
                String::from_utf8_lossy(plain)
            );
        }
        let name = file.to_string_lossy().to_lowercase();
        assert!(!name.contains("zebra") && !name.contains("laptop"));
    }

    // A device with another key is in another room: it hears nothing of
    // this one. And what one room's device sealed does not open in it.
    let mut stranger = Linked::start(&address, &VaultKey::generate().unwrap(), "stranger");
    assert!(stranger.catch_up(0).await.is_empty());
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_finds_its_relay_again_and_hears_what_it_missed() {
    let data = TempDir::new().unwrap();
    let first = relay(data.path(), Limits::default()).await;
    let address = first.local_addr().to_string();
    let key = VaultKey::generate().unwrap();
    let mut laptop = Linked::start(&address, &key, "laptop");
    let mut desk = Linked::start(&address, &key, "desk");
    laptop.catch_up(0).await;
    desk.catch_up(0).await;
    let append = |link: &Linked, tag, text: &str| {
        let conn = link.conn;
        let body = note(text);
        link.asks
            .send(Outbound::Append { conn, tag, body })
            .unwrap();
    };
    append(&laptop, 1, "before");
    assert!(matches!(laptop.log().await, LogItem::Stored { seq: 1, .. }));
    assert!(matches!(desk.log().await, LogItem::Entry { seq: 1, .. }));

    // The relay goes away. Both are told, and keep trying by themselves.
    first.shutdown().await;
    for link in [&mut laptop, &mut desk] {
        loop {
            if let Inbound::Lost { conn: Some(_), .. } = link.hear().await {
                break;
            }
        }
    }
    // What is asked of a connection that has gone is not done later.
    append(&laptop, 2, "into the void");

    // It comes back where it was. The laptop is there first and adds
    // something; the desk, coming after, hears it as what it missed.
    let second = Relay::start(&address, data.path(), Limits::default())
        .await
        .unwrap();
    assert!(laptop.catch_up(1).await.is_empty());
    append(&laptop, 3, "after");
    assert!(matches!(
        laptop.log().await,
        LogItem::Stored { seq: 2, tag: 3 }
    ));
    let missed = desk.catch_up(1).await;
    assert_eq!(missed.len(), 1);
    assert_eq!((missed[0].0, missed[0].1.as_str()), (2, "laptop"));

    // A link with a token the room does not know keeps being refused, and
    // says why.
    let mut wrong = Keys::derive(&key).token().to_vec();
    wrong[0] ^= 1;
    let mut peer = Peer::connect(&second).await;
    peer.say(ToRelay::Hello {
        protocol: PROTOCOL,
        room: ByteBuf::from(Keys::derive(&key).room().to_vec()),
        token: ByteBuf::from(wrong),
    })
    .await;
    assert!(matches!(
        peer.hear().await,
        Some(FromRelay::Refused(Refusal::Token))
    ));
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_not_sealed_with_the_vaults_key_is_passed_over() {
    let data = TempDir::new().unwrap();
    let relay = relay(data.path(), Limits::default()).await;
    let key = VaultKey::generate().unwrap();
    let keys = Keys::derive(&key);

    // Someone who has the room's token but not its key (having watched
    // the network, say) can add to the log; what they add opens nowhere.
    let (mut intruder, _) = Peer::enter(&relay, &keys).await;
    intruder.append(1, b"not sealed at all").await.unwrap();
    let forged = self::keys().seal(folio_sync::keys::Kind::Entry, b"", b"forged");
    intruder.append(2, &forged.unwrap()).await.unwrap();

    let mut device = Linked::start(&relay.local_addr().to_string(), &key, "laptop");
    let said = device.all_after(0).await;
    assert!(
        matches!(
            said[..],
            [
                LogItem::Unreadable { seq: 1 },
                LogItem::Unreadable { seq: 2 }
            ]
        ),
        "{said:?}"
    );
    relay.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_for_one_vault_lets_in_no_other_and_cannot_be_taken_first() {
    let data = TempDir::new().unwrap();
    let keys = keys();
    let limits = Limits {
        only: Some((*keys.room(), folio_sync::keys::token_check(keys.token()))),
        ..Limits::default()
    };
    let relay = relay(data.path(), limits).await;

    // Another vault is not let in, though there is no room here yet.
    let mut other = Peer::connect(&relay).await;
    assert!(matches!(
        other.hello(&self::keys()).await,
        Some(FromRelay::Refused(Refusal::Rooms))
    ));
    // Someone who names the vault's room before any of its devices has,
    // with a token of their own, does not make the room theirs.
    let mut stranger = Peer::connect(&relay).await;
    stranger
        .say(ToRelay::Hello {
            protocol: PROTOCOL,
            room: ByteBuf::from(keys.room().to_vec()),
            token: ByteBuf::from(vec![9; 32]),
        })
        .await;
    assert!(matches!(
        stranger.hear().await,
        Some(FromRelay::Refused(Refusal::Token))
    ));

    // The vault's own devices are let in, and it is their room.
    let (mut member, entries) = Peer::enter(&relay, &keys).await;
    assert!(entries.is_empty());
    member.append(1, b"sealed").await.unwrap();
    let (_, entries) = Peer::enter(&relay, &keys).await;
    assert_eq!(entries, [(1, b"sealed".to_vec())]);
    relay.shutdown().await;
}
