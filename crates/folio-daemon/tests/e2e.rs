//! A real daemon on a real directory, real clients over the real socket.

use std::{fs, future::Future, path::Path, time::Duration};

use folio_core::Vault;
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, ErrorKind, IpcError};
use tempfile::TempDir;

/// Short filesystem waits, but a long flush delay: tests decide when the
/// daemon writes to disk by calling `flush`, so nothing depends on timing.
fn options() -> Options {
    Options {
        flush_delay: Duration::from_secs(30),
        fs_quiet: Duration::from_millis(30),
        fs_max_delay: Duration::from_millis(200),
        ..Options::default()
    }
}

fn vault_dir() -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    dir
}

fn write(dir: &TempDir, path: &str, text: &str) {
    let file = dir.path().join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn read(dir: &TempDir, path: &str) -> String {
    fs::read_to_string(dir.path().join(path)).unwrap()
}

async fn connect(root: &Path, name: &str) -> Client {
    Client::connect(root, name).await.unwrap()
}

/// Poll until `check` holds; panic with `what` if it does not within 10s.
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..500 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting until {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_note_that_cannot_be_written_leaves_the_rest_of_the_vault_usable() {
    let dir = vault_dir();
    write(&dir, "stuck.md", "one");
    write(&dir, "other.md", "see [[stuck]]");
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "writer").await;
    let stuck = client.open("stuck.md").await.unwrap();
    fs::write(dir.path().join("stuck.md"), [0xff, 0xfe, 0x00]).unwrap();
    stuck.append(" two").await.unwrap();
    assert!(client.flush().await.is_err());

    let listed: Vec<String> = (client.overview().await.unwrap().into_iter())
        .map(|note| note.path.to_string())
        .collect();
    assert_eq!(listed, ["other.md", "stuck.md"]);
    assert_eq!(client.backlinks(stuck.id()).await.unwrap().len(), 1);
    drop(stuck);
    drop(client);
    assert!(daemon.shutdown().await.is_err());

    fs::write(dir.path().join("stuck.md"), "one").unwrap();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "writer").await;
    client.flush().await.unwrap();
    assert_eq!(read(&dir, "stuck.md"), "one two");
    drop(client);
    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_returns_the_final_write_error() {
    let dir = vault_dir();
    write(&dir, "note.md", "original");
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "writer").await;
    let note = client.open("note.md").await.unwrap();
    let tmp = dir.path().join(".folio/tmp");
    fs::rename(&tmp, dir.path().join(".folio/tmp-before-test")).unwrap();
    fs::write(tmp, "cannot stage files here").unwrap();
    note.append(" edit").await.unwrap();
    assert!(daemon.shutdown().await.is_err());
    assert!(
        folio_ipc::transport::Endpoint::read(dir.path())
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_and_an_outside_editor_all_keep_their_edits() {
    let dir = vault_dir();
    write(&dir, "notes/a.md", "line one\nline two\n");
    let daemon = Daemon::start(dir.path(), options()).unwrap();

    let alice = connect(dir.path(), "alice").await;
    let bob = connect(dir.path(), "bob").await;
    let a = alice.open("notes/a.md").await.unwrap();
    let b = bob.open("notes/a.md").await.unwrap();
    assert_eq!(a.text(), "line one\nline two\n");

    // Three writers at once. Alice and Bob edit their replicas; the daemon
    // has both edits in memory, not yet on disk...
    a.insert(0, "# Title\n").await.unwrap();
    b.append("from bob\n").await.unwrap();
    // ...when a program that knows nothing about any of this rewrites the
    // file from the content it read earlier.
    write(&dir, "notes/a.md", "line one\nline TWO\n");

    let expected = "# Title\nline one\nline TWO\nfrom bob\n";
    eventually("both replicas hold all three edits", || async {
        a.text() == expected && b.text() == expected
    })
    .await;

    alice.flush().await.unwrap();
    assert_eq!(read(&dir, "notes/a.md"), expected);

    let mut actors: Vec<_> = a
        .history()
        .unwrap()
        .into_iter()
        .filter_map(|c| c.actor)
        .collect();
    actors.sort();
    actors.dedup();
    assert_eq!(actors, ["alice", "bob", "fs"]);

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn many_clients_typing_at_once_lose_nothing() {
    const CLIENTS: usize = 4;
    const LINES: usize = 25;

    let dir = vault_dir();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    connect(dir.path(), "setup")
        .await
        .create("log.md", "")
        .await
        .unwrap();

    let mut writers = Vec::new();
    for c in 0..CLIENTS {
        let root = dir.path().to_path_buf();
        writers.push(tokio::spawn(async move {
            let client = connect(&root, &format!("writer-{c}")).await;
            let note = client.open("log.md").await.unwrap();
            for i in 0..LINES {
                note.append(&format!("writer {c} line {i}\n"))
                    .await
                    .unwrap();
            }
            note
        }));
    }
    let mut notes = Vec::new();
    for writer in writers {
        notes.push(writer.await.unwrap());
    }

    let total = CLIENTS * LINES;
    eventually("every replica has every line", || async {
        notes.iter().all(|n| n.text().lines().count() == total)
    })
    .await;

    let text = notes[0].text();
    assert!(notes.iter().all(|n| n.text() == text), "replicas diverged");
    for c in 0..CLIENTS {
        for i in 0..LINES {
            let line = format!("writer {c} line {i}");
            assert_eq!(
                text.lines().filter(|l| *l == line).count(),
                1,
                "{line:?} should appear exactly once"
            );
        }
    }

    daemon.shutdown().await.unwrap();
    assert_eq!(
        read(&dir, "log.md"),
        text,
        "shutdown writes pending changes"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn renames_and_deletes_reach_clients_that_have_the_note_open() {
    let dir = vault_dir();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let alice = connect(dir.path(), "alice").await;
    let bob = connect(dir.path(), "bob").await;

    let id = alice.create("draft.md", "text").await.unwrap();
    let note = alice.open("draft.md").await.unwrap();

    // Bob renames it through the daemon.
    bob.rename(id, "final.md").await.unwrap();
    eventually("alice sees the new path", || async {
        note.path() == "final.md"
    })
    .await;
    assert_eq!(read(&dir, "final.md"), "text");
    assert!(!dir.path().join("draft.md").exists());

    // Something outside moves the file; the note keeps its identity.
    fs::rename(dir.path().join("final.md"), dir.path().join("moved.md")).unwrap();
    eventually("alice sees the outside move", || async {
        note.path() == "moved.md"
    })
    .await;
    assert_eq!(bob.list().await.unwrap()[0].id, id);

    // Something outside deletes the file.
    fs::remove_file(dir.path().join("moved.md")).unwrap();
    eventually("alice sees the note is gone", || async {
        note.is_removed()
    })
    .await;
    assert!(bob.list().await.unwrap().is_empty());

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_file_dropped_into_the_vault_becomes_a_note() {
    let dir = vault_dir();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "client").await;
    assert!(client.list().await.unwrap().is_empty());

    write(&dir, "inbox/idea.md", "an idea\n");
    eventually("the daemon lists the new file", || async {
        client.list().await.unwrap().len() == 1
    })
    .await;

    let note = client.open("inbox/idea.md").await.unwrap();
    assert_eq!(note.text(), "an idea\n");

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn restarting_the_daemon_keeps_identity_and_history() {
    let dir = vault_dir();

    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "alice").await;
    let id = client.create("a.md", "first\n").await.unwrap();
    let note = client.open("a.md").await.unwrap();
    note.append("second\n").await.unwrap();
    drop((note, client));
    daemon.shutdown().await.unwrap();

    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "bob").await;
    let note = client.open("a.md").await.unwrap();
    assert_eq!(note.id(), id);
    assert_eq!(note.text(), "first\nsecond\n");
    assert_eq!(note.history().unwrap().len(), 2);
    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_come_back_with_a_kind() {
    let dir = vault_dir();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "client").await;

    client.create("a.md", "").await.unwrap();
    let kind = |result: Result<_, IpcError>| match result {
        Err(IpcError::Remote(e)) => e.kind,
        other => panic!(
            "expected a remote error, got {:?}",
            other.map(|_: folio_core::DocId| ())
        ),
    };
    assert_eq!(
        kind(client.create("a.md", "").await),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(client.create("../escape.md", "").await),
        ErrorKind::InvalidPath
    );
    assert_eq!(
        kind(client.open("missing.md").await.map(|n| n.id())),
        ErrorKind::NotFound
    );

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn one_daemon_per_vault_and_no_daemon_is_reported_clearly() {
    let dir = vault_dir();
    assert!(matches!(
        Client::connect(dir.path(), "early").await,
        Err(IpcError::NotRunning(_))
    ));

    let daemon = Daemon::start(dir.path(), options()).unwrap();
    assert!(
        Daemon::start(dir.path(), options()).is_err(),
        "a second daemon must be refused"
    );
    daemon.shutdown().await.unwrap();

    assert!(matches!(
        Client::connect(dir.path(), "late").await,
        Err(IpcError::NotRunning(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_can_own_its_replica_and_apply_remote_edits_when_it_chooses() {
    let dir = vault_dir();
    write(&dir, "a.md", "start\n");
    let daemon = Daemon::start(dir.path(), options()).unwrap();

    let ui = connect(dir.path(), "ui").await;
    let other = connect(dir.path(), "other").await;
    let ui_note = ui.open("a.md").await.unwrap();
    let other_note = other.open("a.md").await.unwrap();

    // The UI takes over its replica: nothing changes it but the UI itself.
    let doc = ui_note.doc();
    ui_note.hold_remote_updates();
    let mut changes = ui_note.changes();
    changes.mark_unchanged();

    other_note.append("from other\n").await.unwrap();
    eventually("the UI is told something arrived", || async {
        changes.has_changed().unwrap_or(false)
    })
    .await;
    assert_eq!(
        doc.text(),
        "start\n",
        "held updates must not touch the replica"
    );

    // The UI edits first, then applies what it was holding.
    ui_note.push_update(doc.insert("ui", 0, "from ui\n").unwrap());
    for update in ui_note.take_remote_updates() {
        doc.import(&update).unwrap();
    }

    let expected = "from ui\nstart\nfrom other\n";
    assert_eq!(doc.text(), expected);
    eventually("the other client converges", || async {
        other_note.text() == expected
    })
    .await;

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn backlinks_and_search_see_what_clients_just_typed() {
    let dir = vault_dir();
    write(&dir, "index.md", "# Index\n\n- [[Plan]]\n");
    write(&dir, "work/plan.md", "The plan mentions a zebra.\n");
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let client = connect(dir.path(), "client").await;

    let plan = client.open("work/plan.md").await.unwrap();
    let index = client.open("index.md").await.unwrap();
    let linking: Vec<_> = client
        .backlinks(plan.id())
        .await
        .unwrap()
        .into_iter()
        .map(|l| (l.path.to_string(), l.line))
        .collect();
    assert_eq!(linking, [("index.md".to_owned(), 2)]);
    assert!(client.backlinks(index.id()).await.unwrap().is_empty());

    // Typed a moment ago and not yet written to disk by the usual timer.
    plan.append("Back to [[index]], past the Okapi.\n")
        .await
        .unwrap();
    let linking = client.backlinks(index.id()).await.unwrap();
    assert_eq!(linking.len(), 1);
    assert_eq!(
        (linking[0].path.as_str(), linking[0].line),
        ("work/plan.md", 1)
    );
    assert_eq!(linking[0].context, "Back to [[index]], past the Okapi.");

    let hits = client.search("okapi", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].path.as_str(), hits[0].line, hits[0].column),
        ("work/plan.md", 1, 28)
    );
    assert_eq!(client.search("zebra", 10).await.unwrap().len(), 1);
    assert!(
        client.search("Zebra", 10).await.unwrap().is_empty(),
        "uppercase makes it exact"
    );

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_client_keeps_back_is_sent_when_it_writes() {
    let dir = vault_dir();
    write(&dir, "a.md", "start\n");
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let ui = connect(dir.path(), "ui").await;
    let other = connect(dir.path(), "other").await;
    let ui_note = ui.open("a.md").await.unwrap();
    let other_note = other.open("a.md").await.unwrap();

    ui_note.hold_edits(true);
    ui_note.append("kept back\n").await.unwrap();
    other_note.append("from other\n").await.unwrap();
    eventually("the other's edit arrives", || async {
        ui_note.text().contains("from other")
    })
    .await;
    ui.flush_open_notes().await.unwrap();
    assert_eq!(read(&dir, "a.md"), "start\nfrom other\n");
    assert_eq!(other_note.text(), "start\nfrom other\n");

    ui_note.write().await.unwrap();
    ui.flush().await.unwrap();
    eventually("the other client has what was written", || async {
        other_note.text() == ui_note.text()
    })
    .await;
    let written = read(&dir, "a.md");
    assert_eq!(written, ui_note.text());
    assert!(written.contains("kept back") && written.contains("from other"));

    ui_note.append("never written\n").await.unwrap();
    let fresh = ui.reopen(ui_note.id()).await.unwrap();
    assert_eq!(fresh.text(), written);
    other_note.append("later\n").await.unwrap();
    eventually("the fresh replica is the one that hears", || async {
        fresh.text().ends_with("later\n")
    })
    .await;
    ui.flush_open_notes().await.unwrap();
    assert!(!read(&dir, "a.md").contains("never written"));

    daemon.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_is_with_its_client_alone_until_it_is_written() {
    let dir = vault_dir();
    let daemon = Daemon::start(dir.path(), options()).unwrap();
    let ui = connect(dir.path(), "ui").await;
    let other = connect(dir.path(), "other").await;

    let draft = ui.draft("ideas/new.md", "# New\n");
    draft.append("a thought\n").await.unwrap();
    ui.flush_open_notes().await.unwrap();
    assert!(draft.is_draft());
    assert!(other.list().await.unwrap().is_empty());
    assert!(!dir.path().join("ideas/new.md").exists());

    draft.write().await.unwrap();
    ui.flush().await.unwrap();
    assert!(!draft.is_draft());
    assert_eq!(read(&dir, "ideas/new.md"), "# New\na thought\n");
    let theirs = other.open("ideas/new.md").await.unwrap();
    assert_eq!(theirs.id(), draft.id());
    theirs.append("from other\n").await.unwrap();
    eventually("the client that made it hears of it", || async {
        draft.text().ends_with("from other\n")
    })
    .await;
    draft.append("more\n").await.unwrap();
    eventually("and is heard", || async {
        theirs.text().ends_with("more\n")
    })
    .await;

    write(&dir, "taken.md", "here already\n");
    let clash = ui.draft("taken.md", "mine\n");
    let refused = clash.write().await;
    assert!(matches!(
        refused,
        Err(IpcError::Remote(e)) if e.kind == ErrorKind::AlreadyExists
    ));
    assert!(clash.is_draft());
    assert_eq!(read(&dir, "taken.md"), "here already\n");

    daemon.shutdown().await.unwrap();
}
